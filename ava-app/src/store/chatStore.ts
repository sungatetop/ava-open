import { create } from "zustand";
import { createSessionActions } from "./chatSessionActions";
import { createMessageActions } from "./chatMessageActions";
import { createSteeringActions } from "./chatSteeringActions";
import {
  bindRememberedAgent,
  CURRENT_WORKSPACE_KEY,
  loadCurrentWorkspaceId,
  loadDefaultWorkspacePath,
  loadReasoningEffort,
  REASONING_EFFORT_KEY,
  saveLastAgentType,
  TURNS_PER_PAGE,
  toActiveAgent,
  type ReasoningEffortChoice,
} from "./chatStoreSupport";
import { Attachment, Message, SendMessageOptions, TodoItem } from "../types/chat";
import { ContextUsage, EngineEvent, ApprovalReply, TokenUsage } from "../types/engine";
import type { TurnDeliverables } from "../types/deliverables";
import type { ActiveAgentInfo } from "../types/agent";
import { sessionsApi } from "../api/sessions";
import type { ApprovalTier, WorkflowState } from "../types/config";
import { workspacesApi, WorkspaceDto } from "../api/workspaces";
import { friendlyBuiltinModelError } from "../utils/builtinModelError";
import { approvalApi } from "../api/approvals";
import { questionApi } from "../api/questions";
import { connectEvents, connectGlobalEvents, EventConnection } from "../events";
import { handleBrowserCmdRequest } from "../utils/browserCommandHandler";
import { useToastStore } from "./toastStore";
import { useGoalStore } from "./goalStore";
import { useGroupStore } from "./groupStore";
import { useModeStore } from "./modeStore";
import { useNotificationStore } from "./notificationStore";
import { useConnectionStore } from "./connectionStore";
import { useCuaPreviewStore } from "./cuaPreviewStore";
import type { NotificationItem, NotificationLevel } from "../types/notification";
import type { NotificationPayload } from "../types/wsFrames";
import { maybeSendOsNotice } from "../components/notification/osNotice";
import {
  reduceChatEvent,
  chatEventEffects,
  hydratePendingRequests,
  PendingApproval,
  ActiveQuestion,
  resolveApprovalCards,
} from "./chatEventApplier";

export interface Session {
  id: string;
  title: string;
  workspace_id: string;
  workspace_path: string;
  session_type: string;
  updated_at: string;
  /** 会话绑定的广场智能体 agent_type（缺省 = 默认主智能体 Ava），供会话列表徽标。 */
  agent_type?: string;
  /** 会话内模型选择 `{provider}:{model_id}`（缺省 = 跟随全局默认），切会话恢复选择器。 */
  model_selection?: string;
}

/** 运行快照（server 权威）：`session_phases`（id → turn|compacting）标记占用来源。 */
export type RunningSnapshot = { session_ids: string[]; session_phases?: Record<string, string> };

/**
 * 按目标会话的占用来源判定恢复态（§9-2 压缩态刷新自愈）：`compacting` 来源
 * 不恢复 isLoading（仅展示压缩中分隔线），避免压缩终态事件在刷新 / 重连窗口
 * 错过后 isLoading 永久卡住；回合来源维持原运行态恢复。
 */
export function resolveRunningPhase(
  id: string,
  running: RunningSnapshot,
): { isLoading: boolean; compacting: boolean } {
  const compacting = running.session_phases?.[id] === "compacting";
  return {
    isLoading: !compacting && running.session_ids.includes(id),
    compacting,
  };
}

export interface ChatState {
  messages: Message[];
  sessions: Session[];
  workspaces: WorkspaceDto[];
  currentWorkspaceId: string | null;
  currentSessionId: string | null;
  isLoading: boolean;
  isSessionLoading: boolean;
  /** 历史分页：更旧方向是否仍有未加载消息（后端 has_more）。 */
  hasMoreOlder: boolean;
  /** 加载更早消息进行中（顶部按钮 loading 态）。 */
  loadingOlder: boolean;
  /** 已加载最旧消息 id（分页游标，取自后端响应首条真实消息，避开合成卡片污染）。 */
  oldestLoadedId: string | null;
  messageQueue: string[];
  runningSessions: string[];
  /** 待处理的审批/计划/目录授权 */
  pendingApprovals: PendingApproval[];
  /** 独立提问弹窗状态（与 pendingApprovals 分离） */
  activeQuestion: ActiveQuestion | null;
  /** 文件变更版本号：Agent 操作工作区文件后自增，供 Canvas 文件树实时刷新 */
  fileRevision: number;
  /** 当前会话的 TodoWrite 清单（todo_updated 事件驱动） */
  todos: TodoItem[];
  /** 当前会话上下文占用快照（usage_updated / run_end / projection 事件下发，输入区 pill 展示） */
  contextUsage: ContextUsage | null;
  /** 当前会话累计用量（step_end 逐桶累加，live-only）：输入区缓存命中 chip 的会话口径来源。 */
  sessionUsage: TokenUsage | null;
  /** 投影水位（Phase 3，随 ChatRuntimeState 同名语义：已应用的最后一个
   *  context_usage delta 的 as_of_seq，baseline 整体归位）。 */
  projectionSeq: number;
  /** 压缩进行中标记（compaction_start → compaction_end bracket 闭环）。 */
  compacting: boolean;
  /** 压缩来源（compaction_start 记录，end/turn_end 清；按会话隔离，切换即清空）。 */
  compactionSource: string | null;
  /** 一轮交付登记（turn_uuid → presented 坐标，事件驱动；按会话隔离，切换即清空）。 */
  turnDeliverables: Record<string, TurnDeliverables>;
  /** 一轮改动文件登记（turn_uuid → summary seq，workspace_changes 驱动；按会话隔离，切换即清空）。 */
  changesByTurn: Record<string, number>;
  /** 当前会话绑定的主线程智能体（会话级；null 信息 = 主智能体 Ava）。 */
  activeAgent: ActiveAgentInfo | null;
  /** 对话输入区思考强度档位（全局；"default" = 跟随模型 caps 配置）。 */
  reasoningEffort: ReasoningEffortChoice;
  /** 切换输入区思考强度档位（localStorage 持久化，跨会话/重启保留）。 */
  setReasoningEffort: (effort: ReasoningEffortChoice) => void;
  /** 当前会话选中的对话模型（`provider:model`；会话级，P1-h：切会话按投影恢复，空 = 跟随全局默认）。 */
  selectedModel: string;
  /** 会话级模型选择投影（sessionId → model id；initChat 从服务端种子，用户选择即更新并 PUT 持久化）。 */
  modelSelections: Record<string, string>;
  /** 切换当前会话的模型选择（投影更新 + 服务端会话级持久化；空串 = 跟随全局默认）。 */
  setSelectedModel: (model: string) => void;

  /** 登出/切号时清空用户数据态（用户级数据隔离阶段四，防内存串显）：
   *  会话/消息/工作空间随重新登录由 initChat 重建；全局偏好
   *  （reasoningEffort、lastAgentType）为机器级偏好，不在此列。 */
  clearUserData: () => void;

  initChat: () => Promise<void>;
  /** 新建会话并切换过去；`workspaceId` 缺省 = 当前工作空间（既有行为不变）。 */
  createNewSession: (workspaceId?: string) => Promise<void>;
  /** 在指定工作空间新建会话并发送一条消息（欢迎卡片跨工作空间点击用）。 */
  sendInWorkspace: (text: string, workspacePath: string) => Promise<void>;
  /** 从指定消息创建分支会话（独立新会话，复制截至该消息的历史）并切换过去。 */
  forkSession: (sessionId: string, messageId: string) => Promise<void>;
  switchSession: (id: string) => Promise<void>;
  /** 激活一个已存在的会话（按 id 直接加载消息并订阅，不依赖 sessions 列表）。用于 Canvas chat 标签绑定独立会话。 */
  activateSession: (id: string) => Promise<void>;
  /** 加载更早的历史消息（游标分页，prepend 合并去重）：主对话顶部「加载更早消息」按钮驱动。 */
  loadOlderMessages: () => Promise<void>;
  deleteSession: (id: string) => Promise<void>;
  /** 归档会话（只写标记，数据保留，可在设置页「历史归档」恢复）。 */
  archiveSession: (id: string) => Promise<void>;
  /** 取消归档（会话回到主列表原位置）。 */
  unarchiveSession: (id: string) => Promise<void>;
  updateSessionTitle: (id: string, title: string) => Promise<void>;
  sendMessage: (text: string, attachments?: Attachment[], options?: SendMessageOptions) => Promise<void>;
  /** 最近一次发送失败草稿（B-2 发送错误可见性）：服务不可达时由 sendMessage
   *  暂存原文与附件，ChatView 回填输入框后清除；登出/切号随 clearUserData 清空。 */
  failedSend: { sessionId: string; text: string; attachments: Attachment[] | null } | null;
  /** 清除失败草稿（ChatView 回填完成后调用）。 */
  clearFailedSend: () => void;
  /** 首屏初始化失败消息（缺陷 2）：initChat 的会话/工作空间列表拉取在边车就绪
   *  竞态重试耗尽后仍失败时写入，ChatView 渲染内联错误条并提供「重试」入口；
   *  重新初始化成功后清除，登出/切号随 clearUserData 清空。 */
  initError: string | null;
  stopTask: () => Promise<void>;
  /** 取消一条待注入插话（乐观删除；409 回滚 + toast）。 */
  cancelSteering: (sessionId: string, msgId: string, itemId: string) => Promise<void>;
  /** 编辑一条待注入插话文本（乐观更新；409 回滚 + toast）。 */
  editSteering: (sessionId: string, msgId: string, itemId: string, text: string) => Promise<void>;
  /** 插话发送一条排队消息：中断当前会话并立即发送该条（先移出队列防重复消费；
   *  若 run 尚未完全结束，发送走排队分支由 run 结束时自动接续，确定性收敛）。 */
  steerNow: (sessionId: string, msgId: string, itemId: string) => Promise<void>;
  /** 手动压缩当前会话上下文（对齐 claude-code /compact）：POST compact，事件流驱动状态刷新。 */
  compactSession: () => Promise<void>;
  /** WS 重连 / Lagged 丢帧后的运行态权威重校准（§9-2 自愈）：拉取 server 权威运行快照
   *  校正 isLoading / runningSessions / compacting——断线窗口或广播 Lagged 静默丢帧错过
   *  `run_end` 终态帧时（messages_state 快照不含 isLoading），busy 卡死的自愈入口。 */
  recoverCompactionOnReconnect: (sessionId: string) => Promise<void>;
  /** 重试会话末轮（仅可重试错误回合，对齐 dsh manual continuation）：POST retry（model 传当前选择的模型），
   *  不新增提问、上下文回拨后续跑；预检失败回滚 + toast。 */
  retrySession: (sessionId: string, model?: string) => Promise<void>;
  setMessages: (messages: Message[]) => void;
  setCurrentWorkspace: (workspaceId: string | null) => void;
  /** 刷新会话与工作空间列表（不切换当前会话/消息） */
  refreshSessions: () => Promise<void>;
  /** 提交审批/计划/目录授权决策 */
  submitApproval: (reply: ApprovalReply) => Promise<void>;
  /** 提交独立提问回答（走 /v1/questions/answer），成功后清空 activeQuestion */
  submitQuestionAnswer: (answer: string) => Promise<void>;
  /** 查询会话当前绑定的智能体（切换器回显；仅当前会话生效，防竞态）。 */
  loadActiveAgent: (sessionId: string) => Promise<void>;
  /** 切换会话主线程智能体（agentType=null 切回主智能体）：服务端持久化 + 引擎注入/清除，下一轮生效。 */
  switchAgent: (sessionId: string, agentType: string | null) => Promise<void>;
  /** 由 WS 事件流驱动 */
  applyEvent: (event: EngineEvent) => void;
  /** 非活跃会话连接的 run_end 路由（多连接并存）：仅清理运行态集合。 */
  markSessionSettled: (sessionId: string) => void;
  /** 通知 Canvas 文件树刷新（Agent 操作工作区文件后调用） */
  bumpFileRevision: () => void;
  /** 以服务端未决审批表为准刷新在途审批卡（切审批档位后重挂转人工请求，UX 缺陷②）。 */
  refreshPendingApprovals: (sessionId?: string) => Promise<void>;
}

/** 会话事件连接池（§5.9 多会话并行订阅，悬浮窗铺垫）：sessionId → 连接。
 *  切换会话不再断开旧连接（复用池内连接），上限 LRU 淘汰防泄漏。 */
const MAX_SESSION_CONNECTIONS = 4;
export const sessionConnections = new Map<string, EventConnection>();
/** 本端已收边的删除会话 id：Tombstone 事件回环去重（本端删除当前会话后，
 * server 广播的 tombstone 事件回流时不再重复 toast/跳转）。 */
export const locallyDeletedSessions = new Set<string>();
/** 全局渠道事件连接（/ws/events）：感知渠道新会话与新消息，刷新侧边栏列表。 */
let globalEventsConnection: EventConnection | null = null;

export function subscribeToSession(sessionId: string, applyEvent: (e: EngineEvent) => void) {
  // 连接池复用：已订阅会话直接保留既有连接（多连接并行，事件按会话路由）。
  if (sessionConnections.has(sessionId)) return;
  // 演进 B：请求服务端尾窗快照（窗口轮数与 HTTP 分页同源，cursor/has_more
  // 随发），消除长会话全量投影传输；Canvas 内嵌聊天不走此处（全量路径）。
  const connection = connectEvents(sessionId, {
    onEvent: (event) => {
      // 事件路由（多连接并存后按会话分流）：仅当前活跃会话事件进主状态机；
      // 非活跃会话仅消费 run_end（清理运行态集合，侧边栏状态即时收敛），
      // 增量 delta 一律丢弃——切回时 switchSession/activateSession 从服务端
      // 权威重拉（messagesPage/running），不丢数据。
      if (useChatStore.getState().currentSessionId !== sessionId) {
        if (event.type === "run_end") {
          useChatStore.getState().markSessionSettled(sessionId);
        }
        return;
      }
      applyEvent(event);
    },
    // 服务端广播 Lagged 丢帧信号（ws 层不再静默吞帧）：被丢帧可能含 `run_end` 等
    // 终态关键帧 → 按 server 权威运行快照重校准 busy 态（自愈）。仅当前活跃会话
    // 触发；非活跃会话切回时 switchSession/activateSession 从权威重拉，无需处理。
    onEventsDropped: () => {
      if (useChatStore.getState().currentSessionId === sessionId) {
        void useChatStore.getState().recoverCompactionOnReconnect(sessionId);
      }
    },
    onStatusChange: (connected) => {
      console.info(`[events] session ${sessionId} ${connected ? "connected" : "disconnected"}`);
      // WS 重连运行态重校准（§9-2 自愈）：断线窗口可能错过 run_end（busy 卡死）与
      // compaction_start（压缩卡丢失）——重连成功后按 server 权威运行快照校正
      // isLoading / runningSessions / compacting 并补插运行卡片（终态事件到达时
      // 闭环收敛）。仅当前活跃会话恢复（恢复逻辑写当前会话状态，后台连接无需触发）。
      if (connected && useChatStore.getState().currentSessionId === sessionId) {
        void useChatStore.getState().recoverCompactionOnReconnect(sessionId);
      }
    },
    onBrowserCmdRequest: (dispatch) => handleBrowserCmdRequest(dispatch),
  }, { windowTurns: TURNS_PER_PAGE });
  sessionConnections.set(sessionId, connection);
  // LRU 淘汰：Map 保插入序，首键即最旧连接。
  while (sessionConnections.size > MAX_SESSION_CONNECTIONS) {
    const oldest = sessionConnections.keys().next().value;
    if (oldest === undefined) break;
    sessionConnections.get(oldest)?.close();
    sessionConnections.delete(oldest);
  }
}

/** 渠道名 → 友好中文标签。 */
function channelLabel(channel: string): string {
  switch (channel) {
    case "wechat":
      return "微信";
    case "dingtalk":
      return "钉钉";
    case "feishu":
      return "飞书";
    default:
      return channel;
  }
}

/** 从通知事件载荷取通知 id：square WS 帧用 notification_id，透传对象本体为 id。 */
function notificationIdOf(payload: Record<string, unknown>): string | null {
  if (typeof payload.id === "string" && payload.id) return payload.id;
  if (typeof payload.notification_id === "string" && payload.notification_id) {
    return payload.notification_id;
  }
  return null;
}

function isNotificationLevel(value: unknown): value is NotificationLevel {
  return value === "info" || value === "success" || value === "warning" || value === "critical";
}

/** notification.created 分派：payload 为通知对象本体 → upsert + 未读 +1 + toast + OS 通知。 */
function handleNotificationCreated(payload: NotificationPayload) {
  const record = payload as Record<string, unknown>;
  const id = notificationIdOf(record);
  if (!id || typeof record.title !== "string") return;
  const item: NotificationItem = {
    id,
    title: record.title,
    body: typeof record.body === "string" ? record.body : "",
    level: isNotificationLevel(record.level) ? record.level : "info",
    category: typeof record.category === "string" ? record.category : "system",
    link: typeof record.link === "string" && record.link ? record.link : null,
    payload: typeof record.payload === "string" ? record.payload : null,
    published_at:
      typeof record.published_at === "number"
        ? record.published_at
        : Math.floor(Date.now() / 1000),
    expire_at: typeof record.expire_at === "number" ? record.expire_at : null,
    read_at: typeof record.read_at === "number" ? record.read_at : null,
  };
  const store = useNotificationStore.getState();
  // 幂等：WS 推送与 HTTP 补拉可能双路到达，已存在仅刷新内容，不重复计未读。
  const exists = store.items.some((n) => n.id === id);
  store.upsert(item);
  if (!exists) store.setUnread(store.unread + 1);
  // critical 用更高强调文案（error 级 toast），其余按级别透传。
  if (item.level === "critical") {
    useToastStore.getState().addToast("error", "紧急通知", `${item.title} — ${item.body}`);
  } else {
    useToastStore.getState().addToast(item.level, item.title, item.body);
  }
  maybeSendOsNotice(item);
}

/** notification.revoked 分派：payload 携带通知 id → 从本地列表移除。 */
function handleNotificationRevoked(payload: NotificationPayload) {
  const id = notificationIdOf(payload as Record<string, unknown>);
  if (id) useNotificationStore.getState().remove(id);
}

/** 建立全局渠道事件连接：渠道新会话/新消息到达时刷新会话列表，侧边栏即时更新。
 *  同时接收内置浏览器命令（browser_cmd_request）：无会话视图打开时，server 经
 *  此常驻通道兜底投递（会话通道优先），确保桌面端任意界面状态下命令可达。 */
export function initGlobalEvents() {
  globalEventsConnection?.close();
  globalEventsConnection = connectGlobalEvents({
    onBrowserCmdRequest: (dispatch) => handleBrowserCmdRequest(dispatch),
    // 服务连接状态透出（B-2 错误可见性）：全局流是「服务可达性」的单一信号，
    // 断连横幅消费。连接建立（启动 + 每次断线重连成功）：增量补拉通知（§5.3）。
    onStatusChange: (connected) => {
      useConnectionStore.getState().setGlobalStreamConnected(connected);
      if (connected) void useNotificationStore.getState().pull();
    },
    onEvent: (event) => {
      switch (event.type) {
        // 同事群聊事件（group_message / group_event / group_invitation / groups_changed）。
        // 注意 groups_changed 不带 `group_` 前缀，不能按前缀路由。
        case "group_message":
        case "group_event":
        case "group_invitation":
        case "groups_changed":
          useGroupStore.getState().handleEvent(event);
          return;
        // 消息通知中心事件（square 经 ava-server 代理透传，payload 为通知对象本体）。
        case "notification.created":
          handleNotificationCreated(event.payload);
          return;
        case "notification.revoked":
          handleNotificationRevoked(event.payload);
          return;
        case "sessions_changed":
          void useChatStore.getState().refreshSessions();
          return;
        case "session_update": {
          void useChatStore.getState().refreshSessions();
          // 非当前会话的渠道新消息 → 桌面 toast 通知，确保「非当前会话也能收到」。
          const current = useChatStore.getState().currentSessionId;
          if (event.session_id !== current) {
            useToastStore
              .getState()
              .addToast("info", "收到新消息", `${channelLabel(event.session_type)}会话有新消息`);
          }
          return;
        }
        // CUA 预览（ADR-015）：订阅窗口截图投喂，投影到 cuaPreviewStore
        // （悬浮窗壳自建连接独立消费同一批事件，主窗口仅维护调试投影）。
        case "cua_preview_started":
        case "cua_preview_frame":
        case "cua_preview_failed":
        case "cua_preview_stopped":
        case "cua_preview_evicted":
        case "cua_preview_pinned":
          useCuaPreviewStore.getState().handleEvent(event);
          return;
        // butler 系列事件由 butlerStore 自建连接消费，此处无动作。
        default:
          return;
      }
    },
  });
}

/** 上报当前激活工作空间路径（渠道入站新会话归属该工作空间）。 */
export function reportActiveWorkspace(workspaceId: string | null | undefined) {
  if (!workspaceId) return;
  const ws = useChatStore.getState().workspaces.find((w) => w.id === workspaceId);
  if (ws?.path) {
    void workspacesApi.setActive(ws.path);
  }
}


export const useChatStore = create<ChatState>((set, get) => {
  const applyEvent = (event: EngineEvent) => {
    const state = get();
    const sessionId = state.currentSessionId ?? "";
    // 事件桥：agent_switched（后端 set_agent 广播）→ 刷新激活智能体 + toast，
    // 不进消息流。覆盖多端同步（广场「使用」、其他窗口的切换）。
    if (event.type === "notice" && event.kind === "agent_switched") {
      let payload: { session_id?: string; agent_type?: string | null; agent_name?: string; is_main?: boolean } = {};
      try {
        payload = JSON.parse(event.text);
      } catch {
        /* payload 解析失败仅跳过回显 */
      }
      // 新会话默认智能体记忆：任何端的显式切换（含广场「使用」）都更新记忆。
      if (payload.agent_type !== undefined) {
        saveLastAgentType(payload.agent_type);
      }
      const target = payload.session_id ?? sessionId;
      if (target === state.currentSessionId) {
        void get().loadActiveAgent(target);
        useToastStore
          .getState()
          .addToast(
            "success",
            "智能体已切换",
            payload.is_main ? "已切换为默认主智能体 Ava" : `已切换为「${payload.agent_name ?? "专家"}」`,
          );
      }
      return;
    }
    // 事件桥：mode_changed（模式两轴变更广播）→ 回填 modeStore（PlanChip / 审批
    // 档位下拉回显），不进消息流。覆盖斜杠命令、模型自主 EnterPlanMode、plan 审批
    // 自动退出与其他端的切换（对齐 dsh plan/mode 状态同步）；无乐观写，状态一律
    // 以广播为准（会话切换时的 REST 加载为纠偏权威）。
    if (event.type === "notice" && event.kind === "mode_changed") {
      try {
        const payload = JSON.parse(event.text) as { workflow: WorkflowState; tier: ApprovalTier };
        if (payload.workflow === "normal" || payload.workflow === "plan") {
          useModeStore.getState().apply(payload.workflow, payload.tier);
        }
      } catch {
        /* 载荷解析失败仅跳过回显（后端广播总为合法 JSON，防御性忽略） */
      }
      return;
    }
    // 事件桥：tombstone（被删会话订阅流广播，§9-4 多端收边）→ toast 提示、列表
    // 移除；正在观看该会话时跳转到列表首个。本端发起的删除由 deleteSession 收边，
    // 经 locallyDeletedSessions 回环去重（事件到达时不再重复 toast/跳转，幂等）。
    if (event.type === "tombstone") {
      const victim = state.currentSessionId;
      if (victim && locallyDeletedSessions.has(victim)) {
        locallyDeletedSessions.delete(victim);
        return;
      }
      useToastStore.getState().addToast("info", "会话已删除", "当前会话已被其他端删除");
      const sessions = get().sessions.filter((x) => x.id !== victim);
      set({ sessions });
      const next = sessions[0]?.id;
      if (victim && next) {
        void get().switchSession(next);
      } else {
        void get().refreshSessions();
      }
      return;
    }
    // 内置模型 D7 错误（F4）：run 以 model_error 终态且错误文本命中 square 网关
    // 三类错误时，toast 友好指引（错误行照旧展示原始文本；未命中零回归）。
    if (event.type === "run_end" && event.outcome === "model_error") {
      const friendly = friendlyBuiltinModelError(event.errors);
      if (friendly) {
        useToastStore
          .getState()
          .addToast("error", friendly.title, friendly.detail ?? "模型调用失败");
      }
    }
    // 副作用（刷新会话列表/goal）在 setState 之外执行，避免渲染期间更新。
    // fileRevision 不在此处自增：主 reducer 对收尾类事件（tool_end 成功
    // 收尾 / turn_end / run_end）统一 +1，避免外层 set 与 reducer 叠加双重自增。
    const effects = chatEventEffects(event);
    if (effects.refreshSessions) void get().refreshSessions();
    if (effects.goalChanged) void useGoalStore.getState().load(sessionId);
    set((s) =>
      reduceChatEvent(
        {
          messages: s.messages,
          isLoading: s.isLoading,
          runningSessions: s.runningSessions,
          pendingApprovals: s.pendingApprovals,
          activeQuestion: s.activeQuestion,
          fileRevision: s.fileRevision,
          todos: s.todos,
          contextUsage: s.contextUsage,
          sessionUsage: s.sessionUsage,
          projectionSeq: s.projectionSeq,
          compacting: s.compacting,
          compactionSource: s.compactionSource,
          turnDeliverables: s.turnDeliverables,
          changesByTurn: s.changesByTurn,
        },
        event,
        // P0-1：透传分页窗口游标，messages_state 快照按窗口语义合并（保留已加载
        // 更旧历史，游标起以快照为权威），不再穿透分页窗口整体替换。
        { sessionId, windowCursor: s.oldestLoadedId },
      ),
    );
    // P0-1 / 演进 B 收尾。尾窗快照（cursor 随发）：合并后首条 == 游标 → 无更旧
    // 历史保留，分页态以快照字段为权威（has_more = 游标方向仍有更早轮次）；
    // 合并后首条更旧（已加载更早历史被保留）→ 既有游标 / hasMoreOlder 仍有效
    // （HTTP 分页在旧边界上的语义未被快照改变），保持不动。全量快照（cursor
    // 缺省，Canvas 兼容路径 / 防御）→ 整体替换后游标已失效，重置为快照首条并
    // 关闭 hasMoreOlder，防止「加载更早」拿失效游标请求到与前端已知内容重叠
    // 的页（去重清空假象）。
    if (event.type === "messages_state") {
      if (event.cursor != null) {
        const after = get();
        if ((after.messages[0]?.id ?? null) === event.cursor) {
          set({ oldestLoadedId: event.cursor, hasMoreOlder: event.has_more ?? false });
        }
      } else {
        const after = get();
        if (after.oldestLoadedId && !after.messages.some((m) => m.id === after.oldestLoadedId)) {
          set({ oldestLoadedId: after.messages[0]?.id ?? null, hasMoreOlder: false });
        }
      }
    }
  };

  return {
    messages: [],
    sessions: [],
    workspaces: [],
    currentWorkspaceId: null,
    currentSessionId: null,
    isLoading: false,
    isSessionLoading: false,
    hasMoreOlder: false,
    loadingOlder: false,
    oldestLoadedId: null,
    messageQueue: [],
    runningSessions: [],
    pendingApprovals: [],
    activeQuestion: null,
    fileRevision: 0,
    todos: [],
    contextUsage: null,
    sessionUsage: null,
    projectionSeq: 0,
    compacting: false,
    compactionSource: null,
    turnDeliverables: {},
    changesByTurn: {},
    activeAgent: null,
    reasoningEffort: loadReasoningEffort(),
    selectedModel: "",
    modelSelections: {},

    // 发送失败草稿暂存（B-2 发送错误可见性）：服务不可达时由 sendMessage 写入，
    // ChatView 回填输入框后清除。
    failedSend: null,
    clearFailedSend: () => set({ failedSend: null }),

    // 首屏初始化失败（缺陷 2）：initChat 列表拉取重试耗尽后写入，ChatView 内联提示。
    initError: null,

    // 会话级模型选择（P1-h）：投影更新 + PUT 持久化；localStorage 过渡键移除，
    // 服务端 sessions_meta.json 为唯一权威。失败静默（投影仍在，下次选择覆盖）。
    setSelectedModel: (model) => {
      const sid = get().currentSessionId;
      if (sid) {
        set((s) => ({
          selectedModel: model,
          modelSelections: { ...s.modelSelections, [sid]: model },
        }));
        void sessionsApi.setModelSelection(sid, model).catch((err) => {
          console.error("[chat] 写入会话模型选择失败:", err);
        });
      } else {
        set({ selectedModel: model });
      }
    },

    setReasoningEffort: (effort) => {
      set({ reasoningEffort: effort });
      try {
        if (effort === "default") {
          localStorage.removeItem(REASONING_EFFORT_KEY);
        } else {
          localStorage.setItem(REASONING_EFFORT_KEY, effort);
        }
      } catch {
        /* ignore */
      }
    },

    clearUserData: () => {
      localStorage.removeItem(CURRENT_WORKSPACE_KEY);
      set({
        sessions: [],
        messages: [],
        workspaces: [],
        currentWorkspaceId: null,
        currentSessionId: null,
        hasMoreOlder: false,
        oldestLoadedId: null,
        messageQueue: [],
        runningSessions: [],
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
        activeAgent: null,
        selectedModel: "",
        modelSelections: {},
        failedSend: null,
        initError: null,
        isLoading: false,
        isSessionLoading: false,
        loadingOlder: false,
      });
    },

    // 切片一：会话生命周期（chatSessionActions.ts，纯搬移，行为不变）。
    ...createSessionActions({
      set,
      get,
      applyEvent,
      subscribeToSession,
      reportActiveWorkspace,
      initGlobalEvents,
      sessionConnections,
      locallyDeletedSessions,
      resolveRunningPhase,
      turnsPerPage: TURNS_PER_PAGE,
      loadCurrentWorkspaceId,
      loadDefaultWorkspacePath,
      bindRememberedAgent,
    }),

    // 切片二：消息发送与运行控制（chatMessageActions.ts，纯搬移）。
    ...createMessageActions({ set, get, resolveRunningPhase }),

    // 切片三：插话与排队（chatSteeringActions.ts，纯搬移）。
    ...createSteeringActions({ set, get }),
    setMessages: (messages) => set({ messages }),

    setCurrentWorkspace: (workspaceId) => {
      set({ currentWorkspaceId: workspaceId });
      reportActiveWorkspace(workspaceId);
      try {
        if (workspaceId) {
          localStorage.setItem(CURRENT_WORKSPACE_KEY, workspaceId);
        } else {
          localStorage.removeItem(CURRENT_WORKSPACE_KEY);
        }
      } catch {
        /* ignore */
      }
    },

    submitApproval: async (reply) => {
      try {
        if (reply.plan !== undefined) {
          // plan_proposed 走独立计划审批回填（/v1/plan/reply，引擎以 plan 文本为键等待）。
          await approvalApi.planReply({
            session_id: reply.session_id,
            plan: reply.plan,
            verdict: reply.verdict,
            mode: reply.mode,
            feedback: reply.feedback,
          });
        } else {
          await approvalApi.reply(reply);
        }
      } catch (err) {
        console.error("[chat] submitApproval 失败:", err);
        // 回填失败明示原因，不再静默吞错（UX 缺陷②）：停止轮次/并发已处理时
        // 未决审批表已清，回填必 404——此时命令并未执行，须告知用户。
        const status = (err as Error & { status?: number }).status;
        const message = err instanceof Error ? err.message : String(err);
        const toast = useToastStore.getState();
        if (status === 404 || message.includes("no pending approval")) {
          toast.addToast("warning", "该轮次已中止", "会话已停止或该审批已被处理，此命令未执行。");
          // 服务端已无此待审批项：以服务端未决表对账，防幻影卡残留（陈旧回填
          // 路径后端也会广播 cancelled 收卡，此处是 WS 断线窗口的兜底）。
          void get().refreshPendingApprovals(reply.session_id);
        } else {
          toast.addToast("error", "审批提交失败", message || "请稍后重试");
        }
      }
      // 乐观精确收卡：只关本次提交对应的卡（其余在途卡由 WS `approval_resolved`
      // 事件逐卡收口），不再全量置 resolved 误杀其它待审批卡。
      set((s) => resolveApprovalCards(s, reply));
    },

    refreshPendingApprovals: async (sessionId) => {
      const sid = sessionId ?? get().currentSessionId;
      if (!sid) return;
      try {
        const { events } = await sessionsApi.getApprovals(sid);
        const hydrated = hydratePendingRequests(events, sid);
        set((s) => {
          // 以服务端未决表为权威对齐在途卡：服务端已不存在（已随审批收敛清理）
          // 的卡片直接移除；服务端仍有而前端缺失的（WS 断线窗口丢失的转人工
          // 请求）重新挂载，避免运行中按钮不渲染导致引擎挂起死锁。
          const keyOf = (ev: EngineEvent) =>
            ev.type === "permission_required"
              ? `perm:${ev.request.tool_call_id ?? ev.request.tool_name}`
              : ev.type;
          const liveKeys = new Set(hydrated.pendingApprovals.map((p) => keyOf(p.event)));
          const merged = s.pendingApprovals.filter((p) => liveKeys.has(keyOf(p.event)));
          const mergedKeys = new Set(merged.map((p) => keyOf(p.event)));
          const added = hydrated.pendingApprovals.filter((p) => !mergedKeys.has(keyOf(p.event)));
          return { pendingApprovals: [...merged, ...added] };
        });
      } catch (err) {
        console.error("[chat] 刷新在途审批失败:", err);
      }
    },

    submitQuestionAnswer: async (answer) => {
      const { currentSessionId, activeQuestion } = get();
      if (!currentSessionId || !activeQuestion) return;
      try {
        // 用引擎生成的 tool_call_id 匹配后端待提问项（/v1/questions/answer 回填）。
        await questionApi.answer({
          session_id: currentSessionId,
          tool_call_id: activeQuestion.tool_call_id,
          answer,
        });
      } catch (err) {
        console.error("[chat] submitQuestionAnswer 失败:", err);
      }
      // 内联工具消息的收尾（content / question 字段）统一由 tool_end 事件写入
      //（R#7：tool_end 为唯一 content 写入点，消除乐观改写被覆盖的瞬时跳变）。
      set({ activeQuestion: null });
    },

    loadActiveAgent: async (sessionId) => {
      try {
        const res = await sessionsApi.getAgent(sessionId);
        // 防竞态：仅当仍是当前会话时回显（快速切会话时旧响应丢弃）。
        if (get().currentSessionId === sessionId) {
          set({ activeAgent: toActiveAgent(res.agent) });
        }
      } catch (err) {
        // 回显失败静默降级为 null（pill 回退主智能体显示），不阻塞会话加载。
        console.error("[chat] loadActiveAgent 失败:", err);
      }
    },

    switchAgent: async (sessionId, agentType) => {
      try {
        const res = await sessionsApi.setAgent(sessionId, agentType);
        // 新会话默认智能体记忆：记录用户显式切换的选择（null = 切回 Ava）。
        saveLastAgentType(agentType);
        // 防竞态：仅当仍是当前会话时回显；toast 由 agent_switched 事件桥统一提示。
        if (get().currentSessionId === sessionId) {
          set({ activeAgent: toActiveAgent(res.agent) });
        }
      } catch (err) {
        console.error("[chat] switchAgent 失败:", err);
        useToastStore
          .getState()
          .addToast(
            "error",
            "切换失败",
            err instanceof Error ? err.message : String(err),
          );
      }
    },

    applyEvent,

    bumpFileRevision: () => set((s) => ({ fileRevision: s.fileRevision + 1 })),
  };
});

// ── 按 id 的消息索引（过程区 Seat per-key 订阅的数据源，对齐 dsh ChatNodeStore）──
// 模块级 Map 而非 state 字段：zustand 任意 set 都会重跑组件 selector，索引对账在
// 本 subscribe（注册最早 → 通知顺序最先）中先于所有 React 订阅者完成，selector
// `getMessageById(id)` 的输出在消息未变时保持同引用，从而只有被替换的消息对应
// 的行重渲染。任意路径（事件/历史加载/重试/撤销）改 messages 都在此统一对账。
const messageIndex = new Map<string, Message>();

/** 按消息 id 读取当前消息（供 Seat 组件在 useChatStore selector 中使用）。 */
export function getMessageById(id: string): Message | undefined {
  return messageIndex.get(id);
}

/** 将索引对账到给定 messages 数组：O(n) 逐条身份比较，仅替换发生变化的条目；
 *  同时按新数组裁剪已删除的条目（含同长度删除+新增的交换情形）。 */
function reconcileMessageIndex(messages: Message[]): void {
  const present = new Set<string>();
  for (const m of messages) {
    present.add(m.id);
    if (messageIndex.get(m.id) !== m) messageIndex.set(m.id, m);
  }
  if (messageIndex.size !== present.size) {
    for (const id of [...messageIndex.keys()]) {
      if (!present.has(id)) messageIndex.delete(id);
    }
  }
}

useChatStore.subscribe((state, prev) => {
  if (state.messages !== prev.messages) reconcileMessageIndex(state.messages);
});
