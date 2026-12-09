import { create } from "zustand";
import { openPath } from "@tauri-apps/plugin-opener";
import { Attachment, Message, SendMessageOptions, TodoItem } from "../types/chat";
import { GOAL_COMMANDS, GOAL_STATUS_LABELS, type GoalCommand } from "../types/goal";
import { ContextUsage, EngineEvent, ApprovalReply } from "../types/engine";
import type { TurnDeliverables } from "../types/deliverables";
import type { ActiveAgentInfo, AgentDef } from "../types/agent";
import { sessionsApi, SessionDto } from "../api/sessions";
import type { ReasoningEffort } from "../api/models";
import type { ApprovalTier, WorkflowState } from "../types/config";
import { workspacesApi, WorkspaceDto } from "../api/workspaces";
import { normalizePath } from "../utils/workspace";
import { friendlyBuiltinModelError } from "../utils/builtinModelError";
import { approvalApi } from "../api/approvals";
import { changesApi } from "../api/changes";
import { questionApi } from "../api/questions";
import { connectEvents, connectGlobalEvents, EventConnection } from "../events";
import { upsertCompactDivider, compactRunningCard } from "./chatEventApplier";
import { toMessages } from "./messageProjection";
import { handleBrowserCmdRequest } from "../utils/browserCommandHandler";
import { useToastStore } from "./toastStore";
import { useGoalStore } from "./goalStore";
import { useGroupStore } from "./groupStore";
import { useModeStore } from "./modeStore";
import { resolveChatModelGuard } from "./modelCatalogStore";
import { useAppViewStore } from "./appViewStore";
import { useNotificationStore } from "./notificationStore";
import type { NotificationItem, NotificationLevel } from "../types/notification";
import { maybeSendOsNotice } from "../components/notification/osNotice";
import {
  reduceChatEvent,
  chatEventEffects,
  hydratePendingRequests,
  nextId,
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

const CURRENT_WORKSPACE_KEY = "ava.current.workspaceId";
/** 与 UserSettings（个人中心-工作目录）共享同一 localStorage 键，读取其 defaultWorkspace。 */
const USER_PREFS_KEY = "ava.user.workspace";
/** 上次显式切换的智能体（新会话默认沿用；空串 = 主智能体 Ava）。 */
const LAST_AGENT_KEY = "ava.current.agentType";
/** 对话输入区思考强度档位（全局 UI 偏好，跨会话/重启保留；"default" = 跟随模型 caps）。 */
const REASONING_EFFORT_KEY = "ava.current.reasoningEffort";
type ReasoningEffortChoice = "default" | ReasoningEffort;

/** 读取输入区思考强度档位（非法值回退 default）。 */
function loadReasoningEffort(): ReasoningEffortChoice {
  try {
    const raw = localStorage.getItem(REASONING_EFFORT_KEY);
    return raw === "off" ||
      raw === "low" ||
      raw === "medium" ||
      raw === "high" ||
      raw === "xhigh" ||
      raw === "max"
      ? raw
      : "default";
  } catch {
    return "default";
  }
}

/** 运行快照（server 权威）：`session_phases`（id → turn|compacting）标记占用来源。 */
type RunningSnapshot = { session_ids: string[]; session_phases?: Record<string, string> };

/**
 * 按目标会话的占用来源判定恢复态（§9-2 压缩态刷新自愈）：`compacting` 来源
 * 不恢复 isLoading（仅展示压缩中分隔线），避免压缩终态事件在刷新 / 重连窗口
 * 错过后 isLoading 永久卡住；回合来源维持原运行态恢复。
 */
function resolveRunningPhase(
  id: string,
  running: RunningSnapshot,
): { isLoading: boolean; compacting: boolean } {
  const compacting = running.session_phases?.[id] === "compacting";
  return {
    isLoading: !compacting && running.session_ids.includes(id),
    compacting,
  };
}

/** 读取上次显式切换的智能体（新会话默认智能体记忆）。 */
function loadLastAgentType(): string | null {
  try {
    return localStorage.getItem(LAST_AGENT_KEY) || null;
  } catch {
    return null;
  }
}

/** 持久化上次显式切换的智能体（null = 主智能体，记为空串）。 */
function saveLastAgentType(agentType: string | null): void {
  try {
    localStorage.setItem(LAST_AGENT_KEY, agentType ?? "");
  } catch {
    /* 持久化失败静默忽略（记忆为体验增强，不阻塞切换） */
  }
}

/**
 * 新会话默认智能体记忆：把上次显式切换的选择绑定到新会话（initChat 空会话 /
 * createNewSession 共用）。绑定失败（如专家已删除）静默回退主智能体；成功时
 * 回填 `created.agent_type` 供会话列表徽标。
 */
async function bindRememberedAgent(created: SessionDto): Promise<ActiveAgentInfo> {
  const lastAgentType = loadLastAgentType();
  if (!lastAgentType) return toActiveAgent(null);
  try {
    const res = await sessionsApi.setAgent(created.id, lastAgentType);
    created.agent_type = res.agent?.agent_type;
    return toActiveAgent(res.agent);
  } catch {
    return toActiveAgent(null);
  }
}

function loadCurrentWorkspaceId(): string | null {
  try {
    return localStorage.getItem(CURRENT_WORKSPACE_KEY);
  } catch {
    return null;
  }
}

/** AgentDef（广场专家）→ 会话激活智能体视图；null = 主智能体 Ava。 */
function toActiveAgent(agent: AgentDef | null): ActiveAgentInfo {
  return agent
    ? {
        agentType: agent.agent_type,
        agentName: agent.agent_name,
        avatar: agent.avatar ?? null,
        isMain: false,
      }
    : { agentType: null, agentName: "Ava", avatar: null, isMain: true };
}

/** 读取个人中心配置的「默认打开的工作区路径」，用于初始化当前工作空间。 */
function loadDefaultWorkspacePath(): string | null {
  try {
    const raw = localStorage.getItem(USER_PREFS_KEY);
    if (!raw) return null;
    const prefs = JSON.parse(raw) as { defaultWorkspace?: string };
    return prefs.defaultWorkspace?.trim() || null;
  } catch {
    return null;
  }
}

/** 历史分页每页轮次（user 消息开启一轮，单轮已含折叠的工具/notice 流水；
 *  后端按完整轮次返回并 clamp 1..50）。按消息条数分页会把一页限在一轮内
 *  且割裂轮次边界，故单位为轮。 */
const TURNS_PER_PAGE = 10;

interface ChatState {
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
const sessionConnections = new Map<string, EventConnection>();
/** 本端已收边的删除会话 id：Tombstone 事件回环去重（本端删除当前会话后，
 * server 广播的 tombstone 事件回流时不再重复 toast/跳转）。 */
const locallyDeletedSessions = new Set<string>();
/** 全局渠道事件连接（/ws/events）：感知渠道新会话与新消息，刷新侧边栏列表。 */
let globalEventsConnection: EventConnection | null = null;

function subscribeToSession(sessionId: string, applyEvent: (e: EngineEvent) => void) {
  // 连接池复用：已订阅会话直接保留既有连接（多连接并行，事件按会话路由）。
  if (sessionConnections.has(sessionId)) return;
  const connection = connectEvents(sessionId, {
    onEvent: (event) => {
      // 服务端广播 Lagged 丢帧信号（ws 层不再静默吞帧）：被丢帧可能含 `run_end` 等
      // 终态关键帧 → 按 server 权威运行快照重校准 busy 态（自愈）。仅当前活跃会话
      // 触发；非活跃会话切回时 switchSession/activateSession 从权威重拉，无需处理。
      if ((event as { type?: string }).type === "events_dropped") {
        if (useChatStore.getState().currentSessionId === sessionId) {
          void useChatStore.getState().recoverCompactionOnReconnect(sessionId);
        }
        return;
      }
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
  });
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
function handleNotificationCreated(event: EngineEvent) {
  const payload = (event as { payload?: unknown }).payload;
  if (!payload || typeof payload !== "object") return;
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
function handleNotificationRevoked(event: EngineEvent) {
  const payload = (event as { payload?: unknown }).payload;
  if (!payload || typeof payload !== "object") return;
  const id = notificationIdOf(payload as Record<string, unknown>);
  if (id) useNotificationStore.getState().remove(id);
}

/** 建立全局渠道事件连接：渠道新会话/新消息到达时刷新会话列表，侧边栏即时更新。
 *  同时接收内置浏览器命令（browser_cmd_request）：无会话视图打开时，server 经
 *  此常驻通道兜底投递（会话通道优先），确保桌面端任意界面状态下命令可达。 */
function initGlobalEvents() {
  globalEventsConnection?.close();
  globalEventsConnection = connectGlobalEvents({
    onBrowserCmdRequest: (dispatch) => handleBrowserCmdRequest(dispatch),
    // 连接建立（启动 + 每次断线重连成功）：增量补拉通知（§5.3 可靠性补偿）。
    onStatusChange: (connected) => {
      if (connected) void useNotificationStore.getState().pull();
    },
    onEvent: (event) => {
      const type = (event as { type?: string }).type;
      // 同事群聊事件（group_message / group_event / group_invitation / groups_changed）。
      if (type?.startsWith("group_")) {
        useGroupStore.getState().handleEvent(event as { type?: string } & Record<string, unknown>);
        return;
      }
      // 消息通知中心事件（square 经 ava-server 代理透传，payload 为通知对象本体）。
      if (type === "notification.created") {
        handleNotificationCreated(event);
        return;
      }
      if (type === "notification.revoked") {
        handleNotificationRevoked(event);
        return;
      }
      if (type === "sessions_changed") {
        void useChatStore.getState().refreshSessions();
      } else if (type === "session_update") {
        const { session_id: sessionId, session_type: sessionType } = event as {
          session_id?: string;
          session_type?: string;
        };
        void useChatStore.getState().refreshSessions();
        // 非当前会话的渠道新消息 → 桌面 toast 通知，确保「非当前会话也能收到」。
        const current = useChatStore.getState().currentSessionId;
        if (sessionId && sessionId !== current) {
          useToastStore
            .getState()
            .addToast("info", "收到新消息", `${channelLabel(sessionType ?? "渠道")}会话有新消息`);
        }
      }
    },
  });
}

/** 上报当前激活工作空间路径（渠道入站新会话归属该工作空间）。 */
function reportActiveWorkspace(workspaceId: string | null | undefined) {
  if (!workspaceId) return;
  const ws = useChatStore.getState().workspaces.find((w) => w.id === workspaceId);
  if (ws?.path) {
    void workspacesApi.setActive(ws.path);
  }
}

/**
 * initChat 重入守卫（UX N10 启动路径根因）：StrictMode 下 App 的初始化 effect
 * 双挂载会并发调用 initChat，两轮 Promise.all 都在对方落盘前查到零会话 →
 * 双双自动新建会话，侧边栏出现两条同名「新会话」占位。同一登录周期共享单例
 * Promise；完成或失败后释放，重新登录时正常重跑。
 */
let initChatInflight: Promise<void> | null = null;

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
          projectionSeq: s.projectionSeq,
          compacting: s.compacting,
          compactionSource: s.compactionSource,
          turnDeliverables: s.turnDeliverables,
          changesByTurn: s.changesByTurn,
        },
        event,
        { sessionId },
      ),
    );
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
    projectionSeq: 0,
    compacting: false,
    compactionSource: null,
    turnDeliverables: {},
    changesByTurn: {},
    activeAgent: null,
    reasoningEffort: loadReasoningEffort(),
    selectedModel: "",
    modelSelections: {},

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
        projectionSeq: 0,
        compacting: false,
        compactionSource: null,
        turnDeliverables: {},
        changesByTurn: {},
        activeAgent: null,
        selectedModel: "",
        modelSelections: {},
        isLoading: false,
        isSessionLoading: false,
        loadingOlder: false,
      });
    },

    initChat: () => {
      if (initChatInflight) return initChatInflight;
      initChatInflight = (async () => {
        try {
          const [sessions, workspaceList, running] = await Promise.all([
            sessionsApi.list(),
            workspacesApi.list(),
            // 运行中会话集合（server 权威）：刷新后恢复 isLoading 运行态
            // （TurnGroup streaming 展开、「正在思考」占位、后续 assistant_delta 续流归组）。
            sessionsApi.running().catch(() => ({ session_ids: [] as string[] })),
          ]);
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
          if (sessions.length === 0) {
            // 零会话自动创建前置守卫（缺陷④同链路）：新建会话跟随全局默认对话模型，
            // 无可用模型时后端 400「未找到默认模型对应的 Provider」——直接不创建，
            // 留在欢迎页（发送入口的 resolveChatModelGuard 会引导配置）。
            const guide = await resolveChatModelGuard();
            if (guide) {
              console.warn("[chat] initChat 零会话自动创建跳过:", guide);
              set({ sessions: [], workspaces, runningSessions: running.session_ids });
              return;
            }
            const preferredPath = workspaces.find((w) => w.id === preferredWorkspaceId)?.path;
            const created = await sessionsApi.create(preferredPath);
            // 新会话默认智能体记忆（与 createNewSession 一致）：沿用上次显式切换的选择。
            const activeAgent = await bindRememberedAgent(created);
            set({
              sessions: [created],
              workspaces,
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
            const [page, ctxSnap, approvals, changeSummaries] = await Promise.all([
              sessionsApi.messagesPage(first.id, { limit: TURNS_PER_PAGE }),
              // 上下文占用快照同批拉取：刷新 / 重启后无需等下一轮 turn_end 即恢复占比 pill。
              sessionsApi.getContextUsage(first.id).catch(() => ({ context_usage: null })),
              // 未决审批/提问同批拉取：刷新 / 重启后恢复 ApprovalCard / QuestionPopover。
              sessionsApi.getApprovals(first.id).catch(() => ({ events: [] })),
              // 历史轮次改动卡片坐标（workspace_changes 仅广播不落 transcript，重启后
              // 由列表端点回灌登记；失败静默为空，卡片不渲染不报错）。
              changesApi.list(first.id).catch(() => []),
            ]);
            const hydrated = hydratePendingRequests(approvals.events, first.id);
            const messages = toMessages(page.messages);
            if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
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
        useToastStore.getState().addToast("warning", "尚未配置可用模型", modelGuide);
        useAppViewStore.getState().openSettingsTab("model");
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
          const [page, todoSnap, ctxSnap, approvals, changeSummaries] = await Promise.all([
            sessionsApi.messagesPage(id, { limit: TURNS_PER_PAGE }),
            sessionsApi.getTodos(id).catch(() => ({ todos: [] })),
            sessionsApi.getContextUsage(id).catch(() => ({ context_usage: null })),
            sessionsApi.getApprovals(id).catch(() => ({ events: [] })),
            // 历史轮次改动卡片坐标（workspace_changes 仅广播不落 transcript，重启后
            // 由列表端点回灌登记；失败静默为空，卡片不渲染不报错）。
            changesApi.list(id).catch(() => []),
          ]);
          const hydrated = hydratePendingRequests(approvals.events, id);
          const messages = toMessages(page.messages);
          if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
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
        const [page, todoSnap, ctxSnap, approvals] = await Promise.all([
          sessionsApi.messagesPage(id, { limit: TURNS_PER_PAGE }),
          sessionsApi.getTodos(id).catch(() => ({ todos: [] })),
          sessionsApi.getContextUsage(id).catch(() => ({ context_usage: null })),
          sessionsApi.getApprovals(id).catch(() => ({ events: [] })),
        ]);
        const hydrated = hydratePendingRequests(approvals.events, id);
        const messages = toMessages(page.messages);
        if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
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
      try {
        const page = await sessionsApi.messagesPage(sessionId, {
          limit: TURNS_PER_PAGE,
          before: oldestLoadedId,
        });
        // 请求期间会话已切换：丢弃过期响应（新会话已重置分页态，不再回写）。
        if (get().currentSessionId !== sessionId) return;
        set((state) => {
          const known = new Set(state.messages.map((m) => m.id));
          // 按 id 去重 prepend（live 事件可能已增量补进窗口边界附近的消息）。
          const older = toMessages(page.messages).filter((m) => !known.has(m.id));
          return {
            messages: [...older, ...state.messages],
            hasMoreOlder: page.has_more,
            oldestLoadedId: page.messages[0]?.id ?? state.oldestLoadedId,
            loadingOlder: false,
          };
        });
      } catch (err) {
        console.error("[chat] loadOlderMessages 失败:", err);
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

    sendMessage: async (text, attachments, options) => {
      // 未配置对话模型前置校验（UX 报告 P0-4，缺陷④）：发送入口最前置判定可用对话
      // 模型，不可用时 toast 引导并跳转模型引擎页。必须先于「无会话早退」——initChat
      // 因无默认模型失败时欢迎页无会话，若放在早退之后会让发送静默无效（缺陷④实况）；
      // 插话 / 排队（busy 态）不拦截——运行中的回合已通过后端模型解析。
      if (!(get().isLoading || get().compacting)) {
        const guide = await resolveChatModelGuard(options?.model || get().selectedModel);
        if (guide) {
          useToastStore.getState().addToast("warning", "尚未配置可用模型", guide);
          useAppViewStore.getState().openSettingsTab("model");
          return;
        }
      }
      // 零会话自愈（UX 报告 P0-2）：initChat 在「尚未配置模型」期跳过自动建会话
      // 后，欢迎页长期处于无会话态；用户完成模型配置的首条发送必须自动补建会话
      // 并继续发送，而不是静默丢弃（输入被清空、无会话、无反馈）。补建失败时
      // createNewSession 已 toast 透出，此处直接返回，不再重复提示。
      let { currentSessionId } = get();
      if (!currentSessionId && text.trim()) {
        await get().createNewSession();
        currentSessionId = get().currentSessionId;
        if (!currentSessionId) return;
      }
      if (!currentSessionId || !text.trim()) return;
      // /compact 手动压缩（对齐 claude-code）：无参数即时命令，直接走压缩链路
      //（乐观命令气泡 + POST compact 由 compactSession 承担）；忙碌时提示不静默。
      if (text.trim() === "/compact") {
        const { compacting, isLoading } = get();
        if (compacting || isLoading) {
          useToastStore.getState().addToast("info", "无法压缩", "会话进行中，请等待回合结束后再压缩");
        } else {
          await get().compactSession();
        }
        return;
      }
      // 斜杠命令：识别 /swarm，注入 directive（后端据此 toggle 会话级 swarm 协作单元）。
      // 消息原文（含命令前缀）保留发送与落盘（对齐 dsh：logged text 单一事实源），
      // 显示层由 InlineTokenRenderer 把 /命令 token 装饰为 pill，刷新后不丢失。
      let directive: string | undefined;
      const slashMatch = text.trim().match(/^\/swarm(?:\s+([\s\S]*))?$/i);
      if (slashMatch) {
        directive = "swarm";
      }

      // /plan 规划工作模式（对齐 claude-code plan 命令 + codex plan 模板）：
      // - `/plan <任务描述>`：进入 plan 工作流状态并把任务描述作为用户消息发送——Agent
      //   以只读工具探索并把计划增量写入计划文件（.ava/plans/），ProposePlan 提交审批；
      // - `/plan`：已在 plan 状态时查看计划文件摘要（对齐 claude-code），否则仅进入 plan；
      // - `/plan open`：用系统默认编辑器打开计划文件（Tauri openPath，浏览器回退展示路径）；
      // - `/plan off`：退出 plan 回 Normal；`/plan status`：查询两轴状态。
      const slashPlan = text.trim().match(/^\/plan(?:\s+([\s\S]+))?$/i);
      if (slashPlan) {
        const arg = slashPlan[1]?.trim() ?? "";
        const toast = useToastStore.getState();
        const keyword = arg.toLowerCase();
        if (keyword === "status") {
          try {
            const [tierRes, wfRes] = await Promise.all([
              sessionsApi.getApprovalTier(currentSessionId),
              sessionsApi.getWorkflowState(currentSessionId),
            ]);
            const wf = wfRes.workflow === "plan" ? "plan（只读）" : wfRes.workflow;
            toast.addToast("info", "权限状态", `审批档位：${tierRes.tier} · 工作流：${wf}`);
          } catch (err) {
            console.error("[chat] /plan 查询失败:", err);
            toast.addToast("error", "权限状态查询失败", err instanceof Error ? err.message : String(err));
          }
          return;
        }
        if (keyword === "off") {
          try {
            await sessionsApi.setWorkflowState(currentSessionId, "normal");
            toast.addToast("success", "已退出 plan 模式", "恢复当前审批档位执行");
          } catch (err) {
            console.error("[chat] /plan 切换失败:", err);
            toast.addToast("error", "工作流状态切换失败", err instanceof Error ? err.message : String(err));
          }
          return;
        }
        if (keyword === "open") {
          try {
            const pf = await sessionsApi.getPlanFile(currentSessionId);
            if (pf.exists && pf.absolutePath) {
              try {
                await openPath(pf.absolutePath);
                toast.addToast("success", "计划文件", `已在系统编辑器打开：${pf.path}`);
              } catch {
                // 浏览器端（非 Tauri）无法调用 openPath，回退展示路径。
                toast.addToast("info", "计划文件", pf.absolutePath);
              }
            } else {
              toast.addToast("info", "计划尚未生成", `计划文件 ${pf.path} 尚未创建`);
            }
          } catch (err) {
            console.error("[chat] /plan open 失败:", err);
            toast.addToast("error", "计划文件查询失败", err instanceof Error ? err.message : String(err));
          }
          return;
        }
        // 裸 /plan：已在 plan 状态时查看计划文件摘要（对齐 claude-code plan 命令）。
        if (!arg) {
          try {
            const wf = await sessionsApi.getWorkflowState(currentSessionId);
            if (wf.workflow === "plan") {
              const pf = await sessionsApi.getPlanFile(currentSessionId);
              if (pf.exists) {
                const lines = pf.content.split("\n").length;
                const title = pf.content.split("\n").find((l) => l.trim())?.trim().slice(0, 60) ?? "";
                toast.addToast("info", "计划文件", `${pf.path}（${lines} 行）${title ? `：${title}` : ""}`);
              } else {
                toast.addToast("info", "计划尚未生成", `计划文件 ${pf.path} 尚未创建，Agent 将在规划时增量写入`);
              }
              return;
            }
          } catch (err) {
            console.error("[chat] /plan 查询失败:", err);
          }
        }
        // 进入 plan 工作流状态（含任务描述或裸 /plan）；切换失败则不发送任务，避免无只读保护执行。
        try {
          await sessionsApi.setWorkflowState(currentSessionId, "plan");
          toast.addToast(
            "success",
            "已进入 plan 模式",
            arg
              ? "Ava 将以只读方式探索并给出计划供你审批"
              : "仅允许只读探索，计划提交确认或取消后将自动退出",
          );
        } catch (err) {
          console.error("[chat] /plan 切换失败:", err);
          toast.addToast("error", "权限模式切换失败", err instanceof Error ? err.message : String(err));
          return;
        }
        // 裸 /plan 仅切换状态（不产生对话回合）；带任务描述则原文继续发送
        // （/plan 前缀保留在消息中，模式语义由系统提示注入）。
        if (!arg) return;
      }

      // /goal 指令。
      // - `/goal <目标>`：持久化目标，并把目标作为普通用户消息发送给 Agent（正常流式响应），
      //   由后端 `<active-goal>` 分节 + continuation 自动续跑推进。
      // - 控制子命令（status/clear/pause/resume/edit/budget）：本地处理，仅更新 GoalBar，
      //   不向对话区追加消息（桌面端保持消息区干净，不展示原始 JSON）。
      const slashGoal = text.trim().match(/^\/goal\s*([\s\S]*)$/i);
      if (slashGoal) {
        const rest = slashGoal[1]?.trim() ?? "";
        const gs = useGoalStore.getState();
        const lower = rest.toLowerCase();

        const isSubcommand =
          rest === "" ||
          lower === "clear" ||
          GOAL_COMMANDS.includes(lower as GoalCommand) ||
          lower.startsWith("edit ") ||
          lower.startsWith("budget ");

        if (isSubcommand) {
          try {
            if (rest === "") {
              await gs.load(currentSessionId);
              const g = useGoalStore.getState().goal;
              if (g) {
                 
                console.info(
                  `[goal] ${g.objective}（${GOAL_STATUS_LABELS[g.status]}，轮次 ${g.turns_executed}，${g.tokens_used} tokens）`,
                );
              }
            } else if (lower === "clear") {
              await gs.clear(currentSessionId);
            } else if (GOAL_COMMANDS.includes(lower as GoalCommand)) {
              await gs.transition(lower as GoalCommand, currentSessionId);
            } else if (lower.startsWith("edit ")) {
              const objective = rest.slice(5).trim();
              if (objective) {
                const g = useGoalStore.getState().goal;
                // 编辑现有目标：保留状态与计账。
                await gs.editGoal(objective, g?.token_budget ?? undefined, currentSessionId);
              }
            } else {
              const n = Number(rest.slice(7).trim());
              if (Number.isFinite(n) && n >= 0) {
                const g = useGoalStore.getState().goal;
                await gs.setGoal(g?.objective ?? "", n, currentSessionId);
              }
            }
          } catch (err) {
             
            console.error("[goal] 操作失败:", err);
          }
          // 控制子命令：仅更新 GoalBar，不追加对话消息。
          return;
        }

        // `/goal <目标>`：持久化目标后，原文作为普通用户消息发给 Agent
        // （/goal 前缀保留显示为 pill；目标语义由后端 <active-goal> 分节注入）。
        try {
          await gs.setGoal(rest, undefined, currentSessionId);
        } catch (err) {
           
          console.error("[goal] setGoal 失败，仍照常发送给 Agent:", err);
        }
      }
      // turn 内插话（对齐 codex steer）：回合进行中允许纯文本插话，下一轮模型调用前
      // 注入并续命；附件 / mention 路由 / 斜杠指令是回合级辅助，不支持插话。
      // 注意 1) mentions 判空必须用 .length：MessageInput 的 extractMentions 恒返回数组
      // （无 mention 时为 []），空数组是 truthy，`!options?.mentions` 会把纯文本误判为不可插话。
      // 注意 2) 不能把 options?.model 当作不可插话条件：MessageInput 在模型列表加载后会把
      // selectedModel 自动设为默认模型（非空），`!options?.model` 恒为 false，会把所有纯文本
      // 插话误判为「切换模型」而拒绝（busy 态 pending bar 永不出现）。模型仅作消息标记。
      const busy = get().isLoading || get().compacting;
      // 提交模式（D1）：运行中提交缺省排队（等待会话结束后自动发送，UI 无模式切换）；
      // 插话（中断当前会话并立即发送）由 QueueDock 推送按钮经 steerNow 显式触发。
      // queue 模式在 run 进行中允许附件/@提及/指令随消息入队（D4：后端以完整消息
      // 本体 admit，轮后消费续跑）。
      const queued = (options?.mode ?? "queue") === "queue";
      const steerEligible =
        !attachments?.length && !directive && !options?.mentions?.length;
      if (busy && (get().compacting || (!steerEligible && !queued))) {
        useToastStore.getState().addToast(
          "info",
          "会话正忙",
          get().compacting
            ? "正在压缩上下文，请稍后再发送"
            : "回合进行中：带附件 / @提及 / 指令（如 /swarm）的消息请等待回合结束、先中断后发送，或改用排队模式",
        );
        return;
      }
      const userMsg: Message = {
        id: nextId("msg"),
        role: "user",
        content: text,
        timestamp: new Date().toISOString(),
        sessionId: currentSessionId,
        model: options?.model,
        // 本回合应答智能体身份（发送时定格，切换后历史不被重贴标签）。
        agentName: get().activeAgent?.agentName ?? "Ava",
        attachments: attachments && attachments.length > 0 ? attachments : undefined,
        // 插话/排队：入队待注入态，收到引擎 input_injected 转正（chatEventApplier）。
        steerState: busy ? "queued" : undefined,
        steerChannel: busy ? (queued ? "queue" : "steer") : undefined,
      };
      set((s) => ({
        messages: [...s.messages, userMsg],
        isLoading: true,
        runningSessions: busy ? s.runningSessions : [...s.runningSessions, currentSessionId],
      }));
      try {
        // 输入区档位覆盖（全局）；options 显式传入时优先，缺省读档位状态。
        const effort = get().reasoningEffort;
        const resp = await sessionsApi.send(currentSessionId, text, {
          model: options?.model,
          reasoningEffort: options?.reasoningEffort ?? (effort === "default" ? undefined : effort),
          directive,
          mentions: options?.mentions,
          mode: options?.mode ?? (busy ? "queue" : undefined),
          attachments: attachments && attachments.length > 0 ? attachments : undefined,
        });
        // 服务端返回 item_id = 该消息已入队（本端 busy 判定可能与服务端失同步，
        // 如 goal 续跑间隙前端 isLoading 短暂为 false）。D3 身份统一：响应 item_id
        // 与 input_queued 广播同 id，按 id 幂等收敛——广播先到时 reducer 已按服务端
        // id 补插气泡（广播事件无 channel 字段，前端统一按排队处理），本地乐观气泡
        // 成为重复行，移除前把本端提交模式回填到广播行，保证 QueueDock 徽标确定；
        // 否则就地转 queued 并绑定 item_id（input_injected 据此定位转正）。
        if (resp?.item_id) {
          const claimed = get().messages.some((m) => m.steerItemId === resp.item_id);
          set((s) => ({
            messages: claimed
              ? s.messages
                  .filter((m) => m.id !== userMsg.id)
                  .map((m) =>
                    m.steerItemId === resp.item_id && !m.steerChannel && userMsg.steerChannel
                      ? { ...m, steerChannel: userMsg.steerChannel }
                      : m,
                  )
              : s.messages.map((m) =>
                  m.id === userMsg.id
                    ? {
                        ...m,
                        steerState: "queued" as const,
                        steerItemId: resp.item_id,
                        steerChannel: m.steerChannel ?? "queue",
                      }
                    : m,
                ),
          }));
        }
        // 首条消息后端会自动生成标题，刷新会话列表同步标题/更新时间。
        void get().refreshSessions();
      } catch (err) {
        console.error("[chat] sendMessage 失败:", err);
        // 发送失败（busy 与非 busy 一致）：移除乐观气泡并 toast 透出后端错误原文
        // （如「未配置对话模型」），避免消息静默留存让用户误以为发送成功。
        // 内置模型 D7 错误（F4）：命中 square 网关三类错误时 toast 友好指引，
        // 未命中保持通用文案（零回归）。
        const friendly = friendlyBuiltinModelError(err);
        useToastStore
          .getState()
          .addToast(
            "error",
            friendly?.title ?? "发送失败",
            friendly?.detail ?? (err instanceof Error ? err.message : String(err)),
          );
        set((s) => ({
          // 失败一律移除乐观气泡（服务端已拒绝，消息不会被处理）；
          // 插话失败仅移除该气泡（回合仍在进行，不重置 isLoading）。
          messages: s.messages.filter((m) => m.id !== userMsg.id),
          isLoading: busy ? s.isLoading : false,
          runningSessions: busy
            ? s.runningSessions
            : s.runningSessions.filter((id) => id !== currentSessionId),
        }));
      }
    },

    cancelSteering: async (sessionId, msgId, itemId) => {
      // 乐观删除：气泡先移除；409（已注入/不存在）回滚并提示。
      const snapshot = get().messages.find((m) => m.id === msgId);
      set((s) => ({ messages: s.messages.filter((m) => m.id !== msgId) }));
      try {
        await sessionsApi.cancelSteering(sessionId, itemId);
      } catch (err) {
        console.error("[chat] cancelSteering 失败:", err);
        if (snapshot) {
          set((s) => ({ messages: [...s.messages, snapshot] }));
        }
        useToastStore.getState().addToast("error", "取消失败", "该插话已注入或不存在");
      }
    },

    editSteering: async (sessionId, msgId, itemId, text) => {
      // 乐观更新：文本先改；409（已注入/不存在）回滚并提示。
      const snapshot = get().messages.find((m) => m.id === msgId);
      set((s) => ({
        messages: s.messages.map((m) => (m.id === msgId ? { ...m, content: text } : m)),
      }));
      try {
        await sessionsApi.updateSteering(sessionId, itemId, text);
      } catch (err) {
        console.error("[chat] editSteering 失败:", err);
        if (snapshot) {
          set((s) => ({ messages: s.messages.map((m) => (m.id === msgId ? snapshot : m)) }));
        }
        useToastStore.getState().addToast("error", "编辑失败", "该插话已注入或不存在");
      }
    },

    steerNow: async (sessionId, msgId, itemId) => {
      // 插话发送：中断当前会话并立即发送该条排队消息。
      // 1) 先把条目移出队列（防中断后 follow-up 消费造成重复发送；移除失败继续——
      //    消息文本在手，极端竞态下最坏重复一次，与 dsh 队列竞态语义一致）；
      // 2) 中断当前 run（keepInbox 保留其余排队条目）；
      // 3) 立即发送：若 run 尚未完全结束，sendMessage 走 busy 排队分支，由 run
      //    结束时自动接续——两种时序下消息都确定被处理。
      const msg = get().messages.find((m) => m.id === msgId);
      if (!msg) return;
      try {
        await sessionsApi.cancelSteering(sessionId, itemId);
      } catch (err) {
        console.error("[chat] steerNow 移除队列条目失败（继续发送）:", err);
      }
      set((s) => ({ messages: s.messages.filter((m) => m.id !== msgId) }));
      if (get().isLoading || get().compacting) {
        await get().stopTask();
      }
      await get().sendMessage(msg.content, msg.attachments);
    },

    stopTask: async () => {
      const { currentSessionId } = get();
      if (!currentSessionId) return;
      try {
        await sessionsApi.interrupt(currentSessionId);
      } catch (err) {
        console.error("[chat] stopTask 失败:", err);
      }
      set((s) => ({
        isLoading: false,
        // 中断本地立即收尾仍 running 的工具：这些调用不可能再有结果，留 running
        // 会让行首呼吸图标 /「执行中… 暂无输出」永久挂住（run_end 广播到达时
        // 走 chatEventApplier 的同一收尾，幂等）。
        messages: s.messages.map((m) =>
          m.toolStatus === "running" && (!m.sessionId || m.sessionId === currentSessionId)
            ? { ...m, toolStatus: "interrupted", streamingArgs: undefined }
            : m,
        ),
      }));
      // keepInbox（对齐后端 cancel_run 保留语义）：中断后未注入队列保留并随下一
      // 次 run 继续调度，提示用户排队内容未被丢弃（可在 QueueDock 编辑/删除/提升）。
      const pendingCount = get().messages.filter(
        (m) => m.steerState === "queued" && m.sessionId === currentSessionId,
      ).length;
      if (pendingCount > 0) {
        useToastStore
          .getState()
          .addToast("info", "已中断", `${pendingCount} 条待处理消息已保留，将在下次对话时继续处理`);
      }
    },

    compactSession: async () => {
      const { currentSessionId, compacting, isLoading } = get();
      if (!currentSessionId || compacting || isLoading) return;
      // 压缩过程状态（compacting → finished/failed）由事件流驱动。
      set({ compacting: true });
      // /compact 命令消息（对齐 claude-code）：手动压缩以用户命令气泡呈现，服务端
      // compact 入口同步落盘普通 user item（sessions/runtime.rs，作为 compacted
      // notice 的血缘锚点），刷新/重载后历史可追溯触发来源。此处乐观插入仅覆盖
      // live 视图，与重载渲染的持久化气泡同构、不同视图不并存。
      // ⚡compact 运行卡片不在此乐观插入：live 卡片由引擎 notice（kind=compact_running，
      // live-only）单一驱动，避免双写。
      const now = Date.now();
      const sid = currentSessionId;
      set((s) => ({
        messages: [
          ...s.messages,
          {
            id: nextId("msg"),
            role: "user" as const,
            content: "/compact",
            timestamp: new Date(now).toISOString(),
            sessionId: sid,
          },
        ],
      }));
      try {
        await sessionsApi.compact(currentSessionId);
      } catch (err) {
        console.error("[chat] compactSession 失败:", err);
        useToastStore
          .getState()
          .addToast("error", "压缩失败", err instanceof Error ? err.message : String(err));
        // POST 未达后端（无事件回写）：追加失败分隔线（kind 对齐引擎落盘 compact_failed）。
        set((s) => ({
          compacting: false,
          compactionSource: null,
          messages: upsertCompactDivider(s.messages, "compact_failed", "历史对话压缩失败", sid),
        }));
      }
    },

    recoverCompactionOnReconnect: async (sid) => {
      // 运行态权威重校准（§9-2 自愈）：重连 / Lagged 丢帧窗口可能错过 `run_end` 终态帧
      // （messages_state 快照不含 isLoading），busy 只能靠切换会话重拉 /running 兜底——
      // 此处直接以 server 权威运行快照校正：不在运行清单 → 解锁 busy；turn 来源维持
      // 运行态；compacting 来源恢复压缩卡片。快照失败保守不动（等待下一窗口）。
      const { currentSessionId } = get();
      if (sid !== currentSessionId) return;
      const running = await sessionsApi.running().catch(() => null);
      // 快照往返期间可能已切会话，落点必须仍是订阅会话。
      if (!running || get().currentSessionId !== sid) return;
      const phase = resolveRunningPhase(sid, running);
      set((s) => {
        // 压缩卡片补插（防重：live notice 卡片已在则仅对齐压缩态）。
        const needsCompactCard =
          phase.compacting &&
          !s.messages.some((m) => m.role === "notice" && m.notice?.kind === "compact_running");
        return {
          isLoading: phase.isLoading,
          compacting: phase.compacting,
          compactionSource: null,
          runningSessions: running.session_ids,
          messages: needsCompactCard
            ? [...s.messages, compactRunningCard(sid, "manual")]
            : s.messages,
        };
      });
      // 断线窗口可能错过 `approval_resolved{cancelled}` 收卡广播（回合取消 /
      // RunEnd 清扫）：重连后以服务端未决表对账，收敛幻影卡。
      void get().refreshPendingApprovals(sid);
    },

    retrySession: async (sessionId, model) => {
      const { isLoading, compacting } = get();
      if (compacting) {
        useToastStore.getState().addToast("info", "会话正忙", "正在压缩上下文，请稍后再试");
        return;
      }
      if (isLoading) {
        useToastStore.getState().addToast("info", "会话正忙", "回合进行中，请等待回合结束或先中断");
        return;
      }
      // 乐观置运行态（对齐 sendMessage）；后端预检失败（末轮非可重试错误）回滚 + toast。
      set((s) => ({
        isLoading: true,
        runningSessions: s.runningSessions.includes(sessionId)
          ? s.runningSessions
          : [...s.runningSessions, sessionId],
      }));
      try {
        const effort = get().reasoningEffort;
        await sessionsApi.retry(sessionId, model, effort === "default" ? undefined : effort);
        void get().refreshSessions();
      } catch (err) {
        console.error("[chat] retrySession 失败:", err);
        set((s) => ({
          isLoading: false,
          runningSessions: s.runningSessions.filter((id) => id !== sessionId),
        }));
        useToastStore
          .getState()
          .addToast("error", "重试失败", err instanceof Error ? err.message : String(err));
      }
    },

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
