/** chatStore 切片一：会话生命周期（纯搬移，行为不变）。
 *
 *  覆盖 initChat / 列表刷新 / 新建 / 分支 / 切换 / 激活 / 历史分页 / 删除 / 归档 /
 *  改名与运行态收边。store 闭包能力（set / get / applyEvent）与 chatStore 内的
 *  会话级单例辅助（事件连接池、全局渠道、工作空间上报）经 `deps` 注入，
 *  切片对 chatStore 仅保留类型依赖，无运行时循环引用。 */

import type { StoreApi } from "zustand";
import { sessionsApi } from "../api/sessions";
import { workspacesApi } from "../api/workspaces";
import { changesApi } from "../api/changes";
import { normalizePath } from "../utils/workspace";
import { compactRunningCard, hydratePendingRequests, hydrateQueuedMessages } from "./chatEventApplier";
import { toMessages } from "./messageProjection";
import { useToastStore } from "./toastStore";
import { useGoalStore } from "./goalStore";
import { resolveChatModelGuard } from "./modelCatalogStore";
import type { ActiveAgentInfo } from "../types/agent";
import type { EngineEvent } from "../types/engine";
import type { EventConnection } from "../events";
import type { SessionDto } from "../api/sessions";
import type { ChatState, RunningSnapshot } from "./chatStore";

/** 会话生命周期切片依赖（由 chatStore 在 create 闭包内注入）。 */
export interface ChatSessionActionDeps {
  set: StoreApi<ChatState>["setState"];
  get: StoreApi<ChatState>["getState"];
  /** 当前会话事件主状态机（chatStore 闭包内定义）。 */
  applyEvent: (event: EngineEvent) => void;
  /** 会话事件订阅（连接池复用 + LRU 淘汰）。 */
  subscribeToSession: (sessionId: string, applyEvent: (e: EngineEvent) => void) => void;
  /** 上报当前激活工作空间路径（渠道入站新会话归属）。 */
  reportActiveWorkspace: (workspaceId: string | null | undefined) => void;
  /** 建立全局渠道事件连接。 */
  initGlobalEvents: () => void;
  /** 会话事件连接池（删除 / 归档时断开对应连接）。 */
  sessionConnections: Map<string, EventConnection>;
  /** 本端已收边的删除会话 id（tombstone 回环去重）。 */
  locallyDeletedSessions: Set<string>;
  /** 按占用来源判定恢复态（compacting 来源不恢复 isLoading）。 */
  resolveRunningPhase: (
    id: string,
    running: { session_ids: string[]; session_phases?: Record<string, string> },
  ) => { isLoading: boolean; compacting: boolean };
  /** 历史分页每页轮次。 */
  turnsPerPage: number;
  loadCurrentWorkspaceId: () => string | null;
  loadDefaultWorkspacePath: () => string | null;
  /** 新会话默认智能体记忆绑定。 */
  bindRememberedAgent: (created: SessionDto) => Promise<ActiveAgentInfo>;
}

/** 首屏列表拉取的边车就绪竞态重试（缺陷 2）：Tauri 壳的登录态恢复可能先于边车
 *  端口监听完成，initChat 的会话/工作空间列表会以网络层失败（err.network，B-2
 *  标记）告终，此前既无重试也无提示——用户面对空侧边栏无从理解。这里仅对网络
 *  失败按线性退避重试（1.2s/2.4s/3.6s/4.8s，总窗口约 12s，覆盖边车冷启动）；
 *  业务错误（4xx/5xx）不重试原样上抛。重试耗尽后由 initChat 落 initError，
 *  供 ChatView 内联提示 + 手动重试。 */
const INIT_RETRY_ATTEMPTS = 5;
const INIT_RETRY_BASE_MS = 1200;

async function withStartupRetry<T>(fn: () => Promise<T>): Promise<T> {
  let lastErr: unknown;
  for (let attempt = 0; attempt < INIT_RETRY_ATTEMPTS; attempt++) {
    if (attempt > 0) {
      await new Promise((resolve) => setTimeout(resolve, INIT_RETRY_BASE_MS * attempt));
    }
    try {
      return await fn();
    } catch (err) {
      lastErr = err;
      if (!(err as { network?: boolean }).network) throw err;
    }
  }
  throw lastErr;
}

/** 会话生命周期动作集合（展开挂载到 useChatStore）。 */
export type ChatSessionActions = Pick<
  ChatState,
  | "initChat"
  | "refreshSessions"
  | "createNewSession"
  | "sendInWorkspace"
  | "forkSession"
  | "switchSession"
  | "activateSession"
  | "loadOlderMessages"
  | "deleteSession"
  | "archiveSession"
  | "unarchiveSession"
  | "markSessionSettled"
  | "updateSessionTitle"
>;

export function createSessionActions(deps: ChatSessionActionDeps): ChatSessionActions {
  const {
    set,
    get,
    applyEvent,
    subscribeToSession,
    reportActiveWorkspace,
    initGlobalEvents,
    sessionConnections,
    locallyDeletedSessions,
    resolveRunningPhase,
    turnsPerPage,
    loadCurrentWorkspaceId,
    loadDefaultWorkspacePath,
    bindRememberedAgent,
  } = deps;

  /**
   * initChat 重入守卫（UX N10 启动路径根因）：StrictMode 下 App 的初始化 effect
   * 双挂载会并发调用 initChat，两轮 Promise.all 都在对方落盘前查到零会话 →
   * 双双自动新建会话，侧边栏出现两条同名「新会话」占位。同一登录周期共享单例
   * Promise；完成或失败后释放，重新登录时正常重跑。
   */
  let initChatInflight: Promise<void> | null = null;

  return {
    initChat: () => {
      if (initChatInflight) return initChatInflight;
      initChatInflight = (async () => {
        try {
          // 首屏列表（缺陷 2）：包一层边车就绪竞态重试，网络失败退避重拉。
          const [sessions, workspaceList, running] = await withStartupRetry(() =>
            Promise.all([
              sessionsApi.list(),
              workspacesApi.list(),
              // 运行中会话集合（server 权威）：刷新后恢复 isLoading 运行态
              // （TurnGroup streaming 展开、「正在思考」占位、后续 assistant_delta 续流归组）。
              sessionsApi.running().catch(() => ({ session_ids: [] as string[] })),
            ]),
          );
          // 拉取成功：清除上一周期的失败横幅（仅曾失败时 set，避免无谓渲染）。
          if (get().initError) set({ initError: null });
          let workspaces = workspaceList;
          // 启动展示的会话与「当前工作空间」必须同源：当前工作空间一律取「启动时打开的
          // 会话」所属工作空间。否则会出现「空间 chip 显示 A、对话属于 B」的错位——新建
          // 会话会落到 A 分组（往往在滚动区之外），侧边栏看起来没有刷新出新建的会话。
          // 「设置优先」：个人中心默认工作区路径（normalize 后精确匹配）的归属优先于
          // 持久化的 currentWorkspaceId；目录尚未注册为工作空间时自动登记，保证侧边栏
          // 出现对应分组。注册失败回退持久化选择，不阻断启动。
          const persisted = loadCurrentWorkspaceId();
          const defaultPath = loadDefaultWorkspacePath();
          const persistedWorkspaceId =
            workspaces.some((w) => w.id === persisted) || sessions.some((s) => s.workspace_id === persisted)
              ? persisted
              : null;
          let preferredWorkspaceId = persistedWorkspaceId;
          if (defaultPath) {
            const target = normalizePath(defaultPath);
            const byPath =
              workspaces.find((w) => normalizePath(w.path) === target)?.id ??
              sessions.find((s) => normalizePath(s.workspace_path) === target)?.workspace_id ??
              null;
            if (byPath) {
              preferredWorkspaceId = byPath;
            } else {
              try {
                const created = await workspacesApi.create(target);
                // 登记成功后同步本地列表：零会话分支按 id 查 path、侧边栏立即可见分组。
                workspaces = [created, ...workspaces];
                preferredWorkspaceId = created.id;
              } catch (err) {
                console.warn("[chat] 默认工作区路径注册失败，回退持久化选择:", err);
              }
            }
          }
          const zeroSessions = sessions.length === 0;
          // 零会话自动创建前置守卫（缺陷④同链路）：新建会话跟随全局默认对话模型，
          // 无可用模型时后端 400「未找到默认模型对应的 Provider」——不创建会话，
          // 留在欢迎页由首屏内联「连接模型」表单接管（UX 报告 P0-4）。此处不提前
          // return：末尾 initGlobalEvents / reportActiveWorkspace 仍需在本路径执行。
          const zeroGuide = zeroSessions ? await resolveChatModelGuard() : null;
          if (zeroSessions && zeroGuide) {
            console.warn("[chat] initChat 零会话自动创建跳过:", zeroGuide);
            set({ sessions: [], workspaces, runningSessions: running.session_ids });
          } else if (zeroSessions) {
            const preferredPath = workspaces.find((w) => w.id === preferredWorkspaceId)?.path;
            const created = await sessionsApi.create(preferredPath);
            // 首启兜底（UX 报告 P0-4）：全新账号未设默认工作区时，后端把会话落到
            // 缺省工作空间并落盘；前端拿不到数据目录，只能回读会话的 workspace_path
            // 补登记，否则侧边栏无分组、空间 chip 为空、文件树找不到根。
            let nextWorkspaces = workspaces;
            if (!preferredPath && created.workspace_path) {
              try {
                const registered = await workspacesApi.create(created.workspace_path);
                nextWorkspaces = [registered, ...workspaces];
              } catch (err) {
                console.warn("[chat] 缺省工作空间登记失败:", err);
              }
            }
            // 新会话默认智能体记忆（与 createNewSession 一致）：沿用上次显式切换的选择。
            const activeAgent = await bindRememberedAgent(created);
            set({
              sessions: [created],
              workspaces: nextWorkspaces,
              currentWorkspaceId: created.workspace_id,
              currentSessionId: created.id,
              messages: [],
              todos: [],
              turnDeliverables: {},
              changesByTurn: {},
              activeAgent,
              // 新会话必然空闲，但全局运行集合仍需初始化（其他会话可能正在运行）。
              runningSessions: running.session_ids,
              // 新会话无会话级模型选择：跟随全局默认（P1-h）。
              selectedModel: "",
              modelSelections: { ...get().modelSelections, [created.id]: "" },
            });
            subscribeToSession(created.id, applyEvent);
            // goal 按会话隔离：新会话加载其目标（通常为空）。
            void useGoalStore.getState().load(created.id);
          } else {
            // 设置优先：偏好工作空间内已有会话时打开其最近一条（列表按最近序），
            // 使启动落在「工作目录」指向的分组；该空间暂无会话则维持全局最近会话。
            const first =
              (preferredWorkspaceId &&
                sessions.find((s) => s.workspace_id === preferredWorkspaceId)) ||
              sessions[0];
            set({
              sessions,
              workspaces,
              currentWorkspaceId: first.workspace_id,
              currentSessionId: first.id,
              // 会话级模型选择投影（P1-h）：以服务端 sessions 列表为种子；
              // 初始会话恢复其持久化选择（缺省 = 跟随全局默认）。
              modelSelections: Object.fromEntries(sessions.map((s) => [s.id, s.model_selection ?? ""])),
              selectedModel: first.model_selection ?? "",
            });
            const [page, ctxSnap, approvals, changeSummaries, queueSnap] = await Promise.all([
              sessionsApi.messagesPage(first.id, { limit: turnsPerPage }),
              // 上下文占用快照同批拉取：刷新 / 重启后无需等下一轮 turn_end 即恢复占比 pill。
              sessionsApi.getContextUsage(first.id).catch(() => ({ context_usage: null })),
              // 未决审批/提问同批拉取：刷新 / 重启后恢复 ApprovalCard / QuestionPopover。
              sessionsApi.getApprovals(first.id).catch(() => ({ events: [] })),
              // 历史轮次改动卡片坐标（workspace_changes 仅广播不落 transcript，重启后
              // 由列表端点回灌登记；失败静默为空，卡片不渲染不报错）。
              changesApi.list(first.id).catch(() => []),
              // 未消费排队条目（B-3 队列恢复）：刷新后重建 QueueDock，避免排队项
              // 在 UI 上消失却仍被消费。
              sessionsApi.getQueue(first.id).catch(() => ({ entries: [] })),
            ]);
            const hydrated = hydratePendingRequests(approvals.events, first.id);
            const messages = toMessages(page.messages);
            if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
            messages.push(...hydrateQueuedMessages(queueSnap.entries, first.id));
            // 压缩中刷新：恢复压缩分隔线而非 isLoading（终态事件错过窗口自愈，§9-2）。
            // `session_phases=compacting` 仅由手动压缩登记（自动压缩不占 busy 表），
            // 故恢复卡片按 manual 形态呈现，与事件流路径同构。
            const runningPhase = resolveRunningPhase(first.id, running);
            if (runningPhase.compacting) messages.push(compactRunningCard(first.id, "manual"));
            set({
              messages,
              // 分页游标取响应首条真实消息（合成卡片 push 之前），供加载更早续接。
              hasMoreOlder: page.has_more,
              oldestLoadedId: page.messages[0]?.id ?? null,
              contextUsage: ctxSnap.context_usage,
              runningSessions: running.session_ids,
              isLoading: runningPhase.isLoading,
              compacting: runningPhase.compacting,
              pendingApprovals: hydrated.pendingApprovals,
              activeQuestion: hydrated.activeQuestion,
              // 历史改动卡片坐标合并登记（合并而非覆盖，防冲掉加载窗口内 live 登记）。
              changesByTurn: {
                ...get().changesByTurn,
                ...Object.fromEntries(changeSummaries.map((s) => [s.turn_uuid, s.seq])),
              },
            });
            subscribeToSession(first.id, applyEvent);
            // 回显该会话绑定的智能体（可能为广场专家）。
            void get().loadActiveAgent(first.id);
            // goal 按会话隔离：初始会话加载其目标。
            void useGoalStore.getState().load(first.id);
          }
          // 渠道会话归属当前工作空间：常驻订阅全局渠道事件 + 上报激活工作区。
          initGlobalEvents();
          reportActiveWorkspace(get().currentWorkspaceId);
        } catch (err) {
          console.error("[chat] initChat 失败:", err);
          // 首屏失败可见化（缺陷 2）：此前仅 console.error，用户面对空侧边栏无
          // 任何解释。写入 initError 供 ChatView 内联横幅 + 手动重试——横幅常驻
          // 优于 toast：启动失败可能持续存在，用户需要稳定的修复入口。
          set({ initError: err instanceof Error ? err.message : String(err) });
        } finally {
          // 全局事件流（群聊 / 通知 / 渠道 / 浏览器命令兜底）是应用级基础设施，
          // 必须在所有初始化路径上建立连接：零会话缺模型提前 return 或接口异常
          // 时跳过会让新账号群聊实时事件永久断链（UX 复测缺陷 D1-C 根因）。
          initGlobalEvents();
          initChatInflight = null;
        }
      })();
      return initChatInflight;
    },

    refreshSessions: async () => {
      try {
        const [sessions, workspaces] = await Promise.all([sessionsApi.list(), workspacesApi.list()]);
        set({ sessions, workspaces });
      } catch (err) {
        console.error("[chat] refreshSessions 失败:", err);
      }
    },

    createNewSession: async (workspaceId) => {
      // 新建前置守卫（缺陷④同链路）：新建会话跟随全局默认对话模型，模型不可用时
      // 后端 400「未找到默认模型对应的 Provider」——先守卫引导，避免裸 400 文案。
      const modelGuide = await resolveChatModelGuard();
      if (modelGuide) {
        // 不再跳转设置页（UX 报告 P0-4）：对话首屏的引导条已内联「连接模型」表单，
        // 跳页会让用户离开首屏、多走两层页面；这里只提示，配置入口留在原地。
        useToastStore.getState().addToast("warning", "尚未配置可用模型", modelGuide);
        return;
      }
      try {
        // 目标工作空间：显式指定优先（欢迎卡片归属），缺省沿用当前工作空间。
        const targetId = workspaceId ?? get().currentWorkspaceId;
        const currentWs = get().workspaces.find((w) => w.id === targetId);
        const created = await sessionsApi.create(currentWs?.path);
        // 新会话默认智能体记忆：沿用上次显式切换的选择（失败回退主智能体）。
        const activeAgent = await bindRememberedAgent(created);
        set((s) => ({
          sessions: [created, ...s.sessions],
          currentWorkspaceId: currentWs?.id ?? created.workspace_id,
          currentSessionId: created.id,
          messages: [],
          pendingApprovals: [],
          activeQuestion: null,
          todos: [],
          contextUsage: null,
          sessionUsage: null,
          projectionSeq: 0,
          compacting: false,
          compactionSource: null,
          turnDeliverables: {},
          changesByTurn: {},
          // 历史分页状态按会话隔离：新会话无历史，重置以免残留上一会话的
          // hasMoreOlder/oldestLoadedId（否则首条消息即显示「加载更早消息」，
          // 且点击会拿旧会话游标跨会话请求）。与 switchSession 的重置对齐。
          hasMoreOlder: false,
          loadingOlder: false,
          oldestLoadedId: null,
          // 新会话必然空闲：清除上一会话残留的生成态。
          isLoading: false,
          activeAgent,
          // 新会话沿用当前显式模型选择：用户刚在下拉中选过的模型不应被静默清空
          // （含 currentSessionId 为空时先选模型、后建会话的时序）；无显式选择时
          // 保持空串 = 跟随全局默认（P1-h）。
          selectedModel: s.selectedModel,
          modelSelections: { ...s.modelSelections, [created.id]: s.selectedModel },
        }));
        subscribeToSession(created.id, applyEvent);
        // 显式选择非空时同步持久化到 sessions_meta，刷新后 switchSession 读回不丢。
        if (get().selectedModel) {
          void sessionsApi
            .setModelSelection(created.id, get().selectedModel)
            .catch((err) => console.error("[chat] 新会话模型选择持久化失败:", err));
        }
        // 侧边栏历史列表刷新：以服务端列表为准（新建会话已登记，含未落盘的 pending
        // 会话），覆盖「欢迎卡片在另一工作空间新建 → 本地乐观项与服务端漂移」的情况。
        void get().refreshSessions();
        // goal 按会话隔离：新会话加载其目标（通常为空）。
        void useGoalStore.getState().load(created.id);
      } catch (err) {
        console.error("[chat] createNewSession 失败:", err);
        // 失败必须透出：点击「新建会话」无任何反馈会让用户误以为按钮失效。
        useToastStore
          .getState()
          .addToast("error", "新建会话失败", err instanceof Error ? err.message : String(err));
      }
    },

    sendInWorkspace: async (text, workspacePath) => {
      const target = normalizePath(workspacePath);
      const ws = get().workspaces.find((w) => normalizePath(w.path) === target);
      // 无匹配工作空间（已删除/未登记）或就是当前工作空间：沿用既有发送路径。
      if (!ws || ws.id === get().currentWorkspaceId) {
        await get().sendMessage(text);
        return;
      }
      const before = get().currentSessionId;
      await get().createNewSession(ws.id);
      // 新建失败（会话未切换）时不发送，避免消息落到旧工作空间的会话里。
      if (get().currentSessionId === before) {
        useToastStore
          .getState()
          .addToast("error", "新建会话失败", "无法在目标工作空间创建会话，请稍后重试");
        return;
      }
      await get().sendMessage(text);
    },

    forkSession: async (sessionId, messageId) => {
      try {
        const created = await sessionsApi.fork(sessionId, messageId);
        // 先入列表再切换：switchSession 依赖 sessions 中的目标项解析工作空间。
        set((s) => ({ sessions: [created, ...s.sessions] }));
        await get().switchSession(created.id);
        useToastStore
          .getState()
          .addToast("success", "分支已创建", `新会话「${created.title}」已就绪，可继续对话`);
      } catch (err) {
        console.error("[chat] forkSession 失败:", err);
        useToastStore
          .getState()
          .addToast("error", "分支创建失败", err instanceof Error ? err.message : String(err));
      }
    },

    switchSession: async (id) => {
      const target = get().sessions.find((s) => s.id === id);
      if (target) {
        // 运行态以 server 集合为准（本地集合可能残留非订阅会话错过的过期条目，
        // 如 A 运行中切走、A 的 turn_end 未被观察）；拉取失败回退本地集合。
        const serverRunning = await sessionsApi.running().catch(() => null);
        const running: RunningSnapshot = serverRunning ?? { session_ids: get().runningSessions };
        const runningPhase = resolveRunningPhase(id, running);
        // 会话级模型选择恢复（P1-h）：投影优先（含未落盘的本地变更），缺省回退
        // sessions 列表携带的持久化值（分支会话由后端复制，天然继承源会话选择）。
        const prevSelections = get().modelSelections;
        const selections =
          id in prevSelections ? prevSelections : { ...prevSelections, [id]: target.model_selection ?? "" };
        // isLoading 按目标会话判定：仍在运行则保持生成态，空闲则立即回到可发送态，
        // 避免全局生成态跨会话残留（如 A 会话运行中切到 B，发送按钮仍显示「停止」）。
        // 压缩中来源仅置压缩态（分隔线由消息拉取后恢复），不置 isLoading。
        set({
          currentSessionId: id,
          currentWorkspaceId: target.workspace_id,
          isSessionLoading: true,
          // P0-3：切换即清空消息列表——旧会话的巨树立即卸载，避免新旧会话内容
          // 并存渲染（拉取完成前闪现旧内容 + 巨树挂载期滚动状态误判）；
          // 消息区骨架条件（messages.length === 0 && isSessionLoading）正好对齐。
          messages: [],
          // 历史分页状态按会话隔离：切换即重置（旧会话的分页态不残留）。
          hasMoreOlder: false,
          loadingOlder: false,
          oldestLoadedId: null,
          runningSessions: running.session_ids,
          isLoading: runningPhase.isLoading,
          // 先清空（pill 短暂回退主智能体），拉取后按该会话绑定回显。
          activeAgent: null,
          // 上下文快照/压缩态按会话隔离：切换即清空，下方拉取时回填快照。
          contextUsage: null,
          // 会话累计用量同样按会话隔离（live-only，切会话即清零，不跨会话继承）。
          sessionUsage: null,
          projectionSeq: 0,
          compacting: runningPhase.compacting,
          compactionSource: null,
          // 轮尾卡片登记按会话隔离：切换即清空（交付 live-only；改动卡片历史坐标
          // 由下方 changesApi.list 回灌，见 set 处合并登记）。
          turnDeliverables: {},
          changesByTurn: {},
          // 会话级模型选择（P1-h）：切会话即恢复该会话的持久化选择。
          modelSelections: selections,
          selectedModel: selections[id] ?? "",
        });
        reportActiveWorkspace(target.workspace_id);
        // goal 按会话隔离：切换会话后重载该会话的目标。
        void useGoalStore.getState().load(id);
        // 回显该会话绑定的智能体（可能为广场专家）。
        void get().loadActiveAgent(id);
        try {
          // 待办快照与消息并行拉取；快照失败静默降级为空（事件流后续增量刷新）。
          // 上下文占用快照同批拉取：刷新 / 重启后无需等下一轮 turn_end 即恢复占比 pill。
          // 未决审批/提问同批拉取：恢复 ApprovalCard / QuestionPopover 运行态。
          const [page, todoSnap, ctxSnap, approvals, changeSummaries, queueSnap] = await Promise.all([
            sessionsApi.messagesPage(id, { limit: turnsPerPage }),
            sessionsApi.getTodos(id).catch(() => ({ todos: [] })),
            sessionsApi.getContextUsage(id).catch(() => ({ context_usage: null })),
            sessionsApi.getApprovals(id).catch(() => ({ events: [] })),
            // 历史轮次改动卡片坐标（workspace_changes 仅广播不落 transcript，重启后
            // 由列表端点回灌登记；失败静默为空，卡片不渲染不报错）。
            changesApi.list(id).catch(() => []),
            // 未消费排队条目（B-3 队列恢复）：切会话后重建 QueueDock。
            sessionsApi.getQueue(id).catch(() => ({ entries: [] })),
          ]);
          const hydrated = hydratePendingRequests(approvals.events, id);
          const messages = toMessages(page.messages);
          if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
          messages.push(...hydrateQueuedMessages(queueSnap.entries, id));
          // 压缩中切回：恢复压缩分隔线（终态事件错过窗口自愈，§9-2）。
          if (runningPhase.compacting) messages.push(compactRunningCard(id, "manual"));
          set({
            messages,
            // 分页游标取响应首条真实消息（合成卡片 push 之前），供加载更早续接。
            hasMoreOlder: page.has_more,
            oldestLoadedId: page.messages[0]?.id ?? null,
            isSessionLoading: false,
            pendingApprovals: hydrated.pendingApprovals,
            activeQuestion: hydrated.activeQuestion,
            todos: todoSnap.todos,
            contextUsage: ctxSnap.context_usage,
            // 历史改动卡片坐标合并登记（合并而非覆盖，防冲掉加载窗口内 live 登记）。
            changesByTurn: {
              ...get().changesByTurn,
              ...Object.fromEntries(changeSummaries.map((s) => [s.turn_uuid, s.seq])),
            },
          });
        } catch {
          set({ messages: [], isSessionLoading: false, hasMoreOlder: false, oldestLoadedId: null });
        }
        subscribeToSession(id, applyEvent);
      }
    },

    activateSession: async (id) => {
      // 运行态以 server 集合为准（同 switchSession）；拉取失败回退本地集合。
      const serverRunning = await sessionsApi.running().catch(() => null);
      const running: RunningSnapshot = serverRunning ?? { session_ids: get().runningSessions };
      const runningPhase = resolveRunningPhase(id, running);
      // isLoading 按目标会话判定（同 switchSession：避免生成态跨会话残留）；
      // 压缩中来源仅置压缩态，不置 isLoading（§9-2）。
      // 会话级模型选择（P1-h）：无 sessions 列表项可回退，按投影恢复（缺省 = 跟随默认）。
      const selections = get().modelSelections;
      set({
        currentSessionId: id,
        isSessionLoading: true,
        // P0-3：切换即清空消息列表（同 switchSession：旧巨树立即卸载，骨架对齐）。
        messages: [],
        // 历史分页状态按会话隔离：切换即重置（同 switchSession）。
        hasMoreOlder: false,
        loadingOlder: false,
        oldestLoadedId: null,
        runningSessions: running.session_ids,
        isLoading: runningPhase.isLoading,
        // 先清空（pill 短暂回退主智能体），拉取后按该会话绑定回显。
        activeAgent: null,
        // 上下文快照/压缩态按会话隔离：切换即清空，下方拉取时回填快照。
        contextUsage: null,
        sessionUsage: null,
        compacting: runningPhase.compacting,
        compactionSource: null,
        // 轮尾卡片/交付登记按会话隔离：切换即清空（交付 live-only；改动卡片历史
        // 坐标由下方 changesApi.list 回灌，见 set 处合并登记）。
        turnDeliverables: {},
        changesByTurn: {},
        // 会话级模型选择（P1-h）。
        selectedModel: selections[id] ?? "",
      });
      // goal 按会话隔离：激活会话后重载该会话的目标。
      void useGoalStore.getState().load(id);
      // 回显该会话绑定的智能体（可能为广场专家）。
      void get().loadActiveAgent(id);
      try {
        // 待办快照与消息并行拉取；快照失败静默降级为空（事件流后续增量刷新）。
        // 上下文占用快照同批拉取：刷新 / 重启后无需等下一轮 turn_end 即恢复占比 pill。
        // 未决审批/提问同批拉取：恢复 ApprovalCard / QuestionPopover 运行态。
        const [page, todoSnap, ctxSnap, approvals, queueSnap] = await Promise.all([
          sessionsApi.messagesPage(id, { limit: turnsPerPage }),
          sessionsApi.getTodos(id).catch(() => ({ todos: [] })),
          sessionsApi.getContextUsage(id).catch(() => ({ context_usage: null })),
          sessionsApi.getApprovals(id).catch(() => ({ events: [] })),
          // 未消费排队条目（B-3 队列恢复）：激活会话后重建 QueueDock。
          sessionsApi.getQueue(id).catch(() => ({ entries: [] })),
        ]);
        const hydrated = hydratePendingRequests(approvals.events, id);
        const messages = toMessages(page.messages);
        if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
        messages.push(...hydrateQueuedMessages(queueSnap.entries, id));
        set({
          messages,
          // 分页游标取响应首条真实消息（合成卡片 push 之前），供加载更早续接。
          hasMoreOlder: page.has_more,
          oldestLoadedId: page.messages[0]?.id ?? null,
          isSessionLoading: false,
          pendingApprovals: hydrated.pendingApprovals,
          activeQuestion: hydrated.activeQuestion,
          todos: todoSnap.todos,
          contextUsage: ctxSnap.context_usage,
        });
      } catch {
        set({ messages: [], isSessionLoading: false, hasMoreOlder: false, oldestLoadedId: null, pendingApprovals: [], activeQuestion: null });
      }
      subscribeToSession(id, applyEvent);
    },

    loadOlderMessages: async () => {
      const { currentSessionId: sessionId, loadingOlder, hasMoreOlder, oldestLoadedId } = get();
      if (!sessionId || loadingOlder || !hasMoreOlder || !oldestLoadedId) return;
      set({ loadingOlder: true });
      const fetchPage = (before: string) =>
        sessionsApi.messagesPage(sessionId, { limit: turnsPerPage, before });
      try {
        // before = oldestLoadedId 为后端权威游标（P0-4：信任游标分页）；known 去重
        // 仅作防御（live 事件可能已增量补进窗口边界附近的消息）。
        let page = await fetchPage(oldestLoadedId);
        // 请求期间会话已切换：丢弃过期响应（新会话已重置分页态，不再回写）。
        if (get().currentSessionId !== sessionId) return;
        const dedupOlder = (p: Awaited<ReturnType<typeof fetchPage>>) => {
          const known = new Set(get().messages.map((m) => m.id));
          return toMessages(p.messages).filter((m) => !known.has(m.id));
        };
        let older = dedupOlder(page);
        // 游标校正重试（防御）：返回页与已加载内容完全重叠（去重清空）且后端仍有
        // 更多 → 游标可能已漂移，以返回页最旧一条校正后重试一次。
        if (older.length === 0 && page.has_more && page.messages.length > 0) {
          page = await fetchPage(page.messages[0].id);
          if (get().currentSessionId !== sessionId) return;
          older = dedupOlder(page);
        }
        if (older.length === 0 && page.has_more) {
          // 重试后仍空：分页链路异常。可见提示替代静默，loadingOlder 复位可再试。
          useToastStore
            .getState()
            .addToast("warning", "未加载到更早消息", "历史分页返回为空，请稍后重试");
        }
        set((state) => ({
          messages: [...older, ...state.messages],
          hasMoreOlder: page.has_more,
          oldestLoadedId: page.messages[0]?.id ?? state.oldestLoadedId,
          loadingOlder: false,
        }));
      } catch (err) {
        console.error("[chat] loadOlderMessages 失败:", err);
        // 失败可见化（P0-4）：静默吞错会让顶部按钮永远转圈、用户无从知晓。
        useToastStore
          .getState()
          .addToast("error", "加载更早消息失败", err instanceof Error ? err.message : String(err));
        set({ loadingOlder: false });
      }
    },

    deleteSession: async (id) => {
      try {
        await sessionsApi.delete(id);
        // 本端发起：登记回环去重标记（tombstone 事件回流时不再重复收边提示）。
        locallyDeletedSessions.add(id);
      } catch (err) {
        console.error("[chat] deleteSession 失败:", err);
      }
      // 连接池收边：删除会话的连接立即关闭，防僵尸连接占用。
      sessionConnections.get(id)?.close();
      sessionConnections.delete(id);
      set((s) => {
        const sessions = s.sessions.filter((x) => x.id !== id);
        const currentSessionId = s.currentSessionId === id ? sessions[0]?.id ?? null : s.currentSessionId;
        return { sessions, currentSessionId };
      });
    },

    /** 归档会话：后端只写标记（transcript 完整保留），本端从主列表移除。 */
    archiveSession: async (id) => {
      try {
        await sessionsApi.archive(id);
      } catch (err) {
        console.error("[chat] archiveSession 失败:", err);
        useToastStore.getState().addToast("error", "归档失败", String(err));
        return;
      }
      // 归档后会话不再可交互：关闭连接，从主列表移除并切到下一个会话。
      sessionConnections.get(id)?.close();
      sessionConnections.delete(id);
      set((s) => {
        const sessions = s.sessions.filter((x) => x.id !== id);
        const currentSessionId = s.currentSessionId === id ? sessions[0]?.id ?? null : s.currentSessionId;
        return { sessions, currentSessionId };
      });
      useToastStore.getState().addToast("info", "会话已归档", "可在 设置 → 历史归档 中恢复");
    },

    /** 取消归档：后端清空标记，本端刷新列表让会话回到原位置。 */
    unarchiveSession: async (id) => {
      try {
        await sessionsApi.unarchive(id);
      } catch (err) {
        console.error("[chat] unarchiveSession 失败:", err);
        useToastStore.getState().addToast("error", "恢复失败", String(err));
        return;
      }
      await get().refreshSessions();
      useToastStore.getState().addToast("success", "已恢复", "会话已回到会话列表");
    },

    /** 非活跃会话连接的 run_end 路由（多连接并存）：仅清理运行态集合。 */
    markSessionSettled: (sessionId) => {
      set((s) => ({ runningSessions: s.runningSessions.filter((id) => id !== sessionId) }));
    },

    updateSessionTitle: async (id, title) => {
      try {
        await sessionsApi.rename(id, title);
      } catch (err) {
        console.error("[chat] updateSessionTitle 失败:", err);
      }
      set((s) => ({
        sessions: s.sessions.map((x) => (x.id === id ? { ...x, title } : x)),
      }));
    },
  };
}
