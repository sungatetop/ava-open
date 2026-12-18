// connectEvents(WS) 订阅 → 回调分派，含断连自动重连。
// 端点解析：注入全局（__AVA_WS__）→ Vite env → 从 HTTP 基址推导（同 host:port）。
// 子协议：["ava", <token>]（见 ava-app-design.md 第 3 节鉴权）。
//
// 帧契约：各端点下发的 wire 帧类型由调用处经泛型指定（见 types/wsFrames.ts），
// 连接层负责把控制帧（browser_cmd_request / events_dropped / connected）就地
// 分派给对应回调，业务帧按原样交给 onEvent —— 因此消费端拿到的 onEvent 参数
// 已是收窄后的业务帧联合，无需任何类型断言。

import type { EngineEvent } from "./types/engine";
import type { BrowserDispatch } from "./types/browser";
import type { OrchestrationEvent } from "./types/orchestration";
import type { WorkflowWsMessage } from "./types/workflow";
import type { BrowserCmdFrame, GlobalMessage, SessionFrame } from "./types/wsFrames";
import { getSessionToken, httpBase, wsBaseFromHttp } from "./api/client";

function resolveWsBase(): string {
  if (typeof window !== "undefined" && window.__AVA_WS__) {
    return window.__AVA_WS__;
  }
  if (import.meta.env.VITE_AVA_WS) {
    return import.meta.env.VITE_AVA_WS;
  }
  // 缺省从 HTTP 基址推导（同 host:port）：多实例部署只注入 HTTP 基址时，
  // WS 与 HTTP 指向同一实例，不再落回默认 8765（UX 缺陷 F7）。
  return wsBaseFromHttp(httpBase);
}

function resolveToken(): string {
  if (typeof window !== "undefined" && window.__AVA_TOKEN__) {
    return window.__AVA_TOKEN__;
  }
  if (import.meta.env.VITE_AVA_TOKEN) {
    return import.meta.env.VITE_AVA_TOKEN;
  }
  // 浏览器端（无桌面壳注入）：回退账号级 session_token，与 HTTP 客户端同源，
  // 否则 login_guard 收紧（缺陷⑨）后 WS 一律"缺少会话令牌"被拒。
  return getSessionToken() || "";
}

export interface EventHandlers<TEvent> {
  onEvent?: (event: TEvent) => void;
  onStatusChange?: (connected: boolean) => void;
  onError?: (error: Event) => void;
  /** 收到 server 下发的内置浏览器命令帧（browser_cmd_request）。 */
  onBrowserCmdRequest?: (dispatch: BrowserDispatch) => void;
  /** 服务端广播 Lagged 丢帧信号（仅会话流；count 为被丢弃的帧数）。 */
  onEventsDropped?: (count: number) => void;
}

/** 单帧分派结果：控制帧就地消费，业务帧交由 onEvent。 */
type FrameOutcome<TEvent> =
  | { kind: "event"; event: TEvent }
  | { kind: "browser"; dispatch: BrowserDispatch }
  | { kind: "dropped"; count: number }
  | { kind: "ignore" };

interface SocketOptions<TEvent> {
  /** JSON 帧 → 分派结果；连接层只做解析，不解释任何 type 语义。 */
  classify: (raw: unknown) => FrameOutcome<TEvent>;
  /** 合帧判定谓词：高频流式增量在同一帧内合并派发（见 COALESCIBLE_EVENTS）。 */
  coalescible: (event: TEvent) => boolean;
}

/** 存活连接注册表（断连横幅「立即重试」批量重连用）：connectSocket 登记、
 *  close() 注销，仅本模块内部维护。 */
const liveConnections = new Set<EventConnection>();

export interface EventConnection {
  close: () => void;
  connected: () => boolean;
  /** 立即发起下一轮连接尝试（跳过剩余退避等待）；连接中/已连接时为 no-op。 */
  reconnectNow: () => void;
}

interface ActiveConnection {
  socket: WebSocket | null;
  closed: boolean;
  retryTimer: number | null;
  connected: boolean;
  reconnectDelay: number;
}

const RETRY_DELAY_MS = 2000;
const MAX_RETRY_DELAY_MS = 15000;

/** 按 rAF 合帧派发的高频流式增量事件（文本逐段追加，帧内多条合并为一次渲染）。 */
const COALESCIBLE_EVENTS = new Set(["assistant_delta", "reasoning_delta", "tool_call_delta"]);

/**
 * 团队流合帧谓词：成员 delta 包在 `notice{kind:"team_member_event"}` 信封内
 * （text 为 `{member_id,name,turn,event}` JSON），内层 event 为 delta 类时合帧。
 * 并行模式下多成员 delta 速率叠加，若不合帧则每条 WS 消息一次同步渲染，渲染
 * 风暴拖慢 WS 接收 → TCP 背压 → 服务端广播缓冲积压 → Lagged 丢帧（内容跳段）。
 */
function isTeamMemberDelta(data: EngineEvent): boolean {
  if (data.type !== "notice") return false;
  if (data.kind !== "team_member_event") return false;
  try {
    const inner = JSON.parse(data.text) as { event?: { type?: string } };
    return inner.event?.type !== undefined && COALESCIBLE_EVENTS.has(inner.event.type);
  } catch {
    return false;
  }
}

/** 会话流帧归类：控制帧就地分派，其余为引擎事件（含团队流 notice 信封）。 */
function classifySessionFrame(raw: unknown): FrameOutcome<EngineEvent> {
  const frame = raw as SessionFrame;
  if (frame.type === "browser_cmd_request") return { kind: "browser", dispatch: frame };
  if (frame.type === "events_dropped") return { kind: "dropped", count: frame.count };
  // 握手帧无业务语义（连接态已由 onopen/onclose 驱动），直接丢弃。
  if (frame.type === "connected") return { kind: "ignore" };
  return { kind: "event", event: frame };
}

/** 全局流帧归类：浏览器命令帧就地分派，其余为跨模块广播业务帧。 */
function classifyGlobalFrame(raw: unknown): FrameOutcome<GlobalMessage> {
  const frame = raw as GlobalMessage | BrowserCmdFrame | { type: "connected" };
  if (frame.type === "browser_cmd_request") return { kind: "browser", dispatch: frame };
  if (frame.type === "connected") return { kind: "ignore" };
  return { kind: "event", event: frame };
}

/** 编排流帧归类：该端点只有业务帧，无握手/控制帧。 */
function classifyOrchestrationFrame(raw: unknown): FrameOutcome<OrchestrationEvent> {
  return { kind: "event", event: raw as OrchestrationEvent };
}

/** 工作流流帧归类：按 `kind` 判别，该端点只有业务帧。 */
function classifyWorkflowFrame(raw: unknown): FrameOutcome<WorkflowWsMessage> {
  return { kind: "event", event: raw as WorkflowWsMessage };
}

/**
 * 通用 WS 连接：建立 socket、断连自动重连、消息回调分派。
 */
function connectSocket<TEvent>(
  url: string,
  token: string,
  handlers: EventHandlers<TEvent>,
  options: SocketOptions<TEvent>,
): EventConnection {
  const protocols = token ? ["ava", token] : undefined;

  const conn: ActiveConnection = {
    socket: null,
    closed: false,
    retryTimer: null,
    connected: false,
    reconnectDelay: RETRY_DELAY_MS,
  };

  const setConnected = (connected: boolean) => {
    if (conn.connected !== connected) {
      conn.connected = connected;
      handlers.onStatusChange?.(connected);
    }
  };

  const scheduleReconnect = () => {
    if (conn.closed) return;
    conn.reconnectDelay = Math.min(conn.reconnectDelay * 1.5, MAX_RETRY_DELAY_MS);
    conn.retryTimer = window.setTimeout(open, conn.reconnectDelay);
  };

  // 流式增量合帧：assistant_delta / reasoning_delta 高频到达时按帧缓冲，同帧多条
  // 在一次 rAF 回调内顺序派发（React 对同一同步块内的更新自动批处理 → 单次渲染），
  // 把渲染节奏从「每条 WS 消息一次同步渲染」压到「每帧至多一次」，避免高频流式
  // 期间嵌套更新计数持续累积触发 Maximum update depth exceeded。
  let pendingDeltas: TEvent[] = [];
  let flushHandle: number | null = null;

  const flushDeltas = () => {
    if (flushHandle !== null) {
      window.cancelAnimationFrame(flushHandle);
      flushHandle = null;
    }
    if (pendingDeltas.length === 0) return;
    const batch = pendingDeltas;
    pendingDeltas = [];
    for (const ev of batch) handlers.onEvent?.(ev);
  };

  const open = () => {
    if (conn.closed) return;
    let socket: WebSocket;
    try {
      socket = new WebSocket(url, protocols);
    } catch (err) {
      console.error("[events] WS 创建失败:", err);
      scheduleReconnect();
      return;
    }
    conn.socket = socket;

    socket.onopen = () => {
      conn.reconnectDelay = RETRY_DELAY_MS;
      setConnected(true);
    };

    socket.onmessage = (msg) => {
      // C-1 分流：JSON.parse 失败才报「解析事件失败」；消费者（onEvent）异常原样
      // 上抛——此前同住一个 catch，React 渲染错误被误报为解析失败，掩盖真实缺陷。
      let raw: unknown;
      try {
        raw = JSON.parse(msg.data as string);
      } catch (err) {
        console.error("[events] 解析事件失败:", err);
        return;
      }
      const outcome = options.classify(raw);
      if (outcome.kind === "browser") {
        handlers.onBrowserCmdRequest?.(outcome.dispatch);
        return;
      }
      if (outcome.kind === "dropped") {
        handlers.onEventsDropped?.(outcome.count);
        return;
      }
      if (outcome.kind === "ignore") return;
      // 流式增量走合帧缓冲；其余事件先冲刷缓冲再派发，严格保持全局事件顺序。
      if (options.coalescible(outcome.event)) {
        pendingDeltas.push(outcome.event);
        if (flushHandle === null) {
          flushHandle = window.requestAnimationFrame(flushDeltas);
        }
        return;
      }
      flushDeltas();
      handlers.onEvent?.(outcome.event);
    };

    socket.onclose = () => {
      flushDeltas();
      setConnected(false);
      if (!conn.closed) {
        scheduleReconnect();
      }
    };

    socket.onerror = (e) => {
      handlers.onError?.(e);
      // onclose 会随后触发并调度重连
    };
  };

  open();

  const handle: EventConnection = {
    close: () => {
      conn.closed = true;
      flushDeltas();
      if (conn.retryTimer !== null) {
        window.clearTimeout(conn.retryTimer);
        conn.retryTimer = null;
      }
      conn.socket?.close();
      conn.socket = null;
      setConnected(false);
      liveConnections.delete(handle);
    },
    connected: () => conn.connected,
    // 手动重连（断连横幅「立即重试」）：退避等待期内的连接跳过剩余等待马上
    // 重试；连接中/已连接的连接为 no-op（避免重复建连泄漏 socket）。
    reconnectNow: () => {
      if (conn.closed) return;
      const ready = conn.socket?.readyState;
      if (ready === WebSocket.CONNECTING || ready === WebSocket.OPEN) return;
      if (conn.retryTimer !== null) {
        window.clearTimeout(conn.retryTimer);
        conn.retryTimer = null;
      }
      open();
    },
  };
  liveConnections.add(handle);
  return handle;
}

/** 立即重连全部存活连接（断连横幅「立即重试」）：对退避等待中的连接跳过剩余
 *  等待马上重试；任一连接恢复后 onStatusChange(true) 驱动横幅自动消失。 */
export function reconnectAllStreams(): void {
  for (const conn of liveConnections) conn.reconnectNow();
}

/** 会话流连接选项：缺省按顶层 delta 类型合帧。 */
const SESSION_SOCKET: SocketOptions<EngineEvent> = {
  classify: classifySessionFrame,
  coalescible: (event) => COALESCIBLE_EVENTS.has(event.type),
};

/** 团队流连接选项：成员 delta 包在 notice 信封内，按内层事件类型合帧。 */
const TEAM_SOCKET: SocketOptions<EngineEvent> = {
  classify: classifySessionFrame,
  coalescible: isTeamMemberDelta,
};

/**
 * 订阅某会话的事件流，自动断连重连。
 * 可选 `windowTurns`：传入即请求服务端尾窗快照（`?window=<轮数>`，演进 B——
 * `messages_state` 只含尾部完整轮次窗口并随发 `cursor` / `has_more`，消除长会话
 * 全量投影传输）；缺省 = 全量快照（Canvas 内嵌聊天兼容路径）。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectEvents(
  sessionId: string,
  handlers: EventHandlers<EngineEvent>,
  options?: { windowTurns?: number },
): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const windowQs = options?.windowTurns != null ? `?window=${options.windowTurns}` : "";
  const url = `${wsBase}/ws/session/${encodeURIComponent(sessionId)}${windowQs}`;
  return connectSocket(url, token, handlers, SESSION_SOCKET);
}

/**
 * 订阅全局渠道事件流（`/ws/events`），常驻连接。
 * 事件类型：`sessions_changed`（新建渠道会话）、`session_update`（渠道新消息）。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectGlobalEvents(handlers: EventHandlers<GlobalMessage>): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/events`;
  return connectSocket(url, token, handlers, {
    classify: classifyGlobalFrame,
    coalescible: () => false,
  });
}

/**
 * 订阅智能体团队事件流（`/ws/agent-teams/{teamId}`）。
 * 事件类型：`notice{kind:"TeamStatus"}`（运行状态）、`notice{kind:"team_member_message"}`
 * （成员产出）、`notice{kind:"team_member_event"}`（成员引擎事件流，内层 delta 走合帧）、
 * `notice{kind:"team_member_resync"}`（服务端广播 Lagged 丢帧通知，消费侧全量重拉自愈）。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectTeamEvents(
  teamId: string,
  handlers: EventHandlers<EngineEvent>,
): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/agent-teams/${encodeURIComponent(teamId)}`;
  return connectSocket(url, token, handlers, TEAM_SOCKET);
}

/**
 * 订阅编排会话事件流（`/ws/orchestration/{id}`）。
 * 事件类型：`{kind:"session"}`（定义态全量）、`{kind:"run_state"}`（运行态全量同步）、
 * `{kind:"node_status"}` / `{kind:"node_result"}`（node_id 增量打补丁）、`{kind:"progress"}`（图级进度）。
 */
export function connectOrchestrationEvents(
  sessionId: string,
  onEvent: (event: OrchestrationEvent) => void,
  onStatusChange?: (connected: boolean) => void,
): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/orchestration/${encodeURIComponent(sessionId)}`;
  return connectSocket(url, token, { onEvent, onStatusChange }, {
    classify: classifyOrchestrationFrame,
    coalescible: () => false,
  });
}

/**
 * 订阅工作流 run 事件流（`/ws/workflow/{runId}`，独立于 orchestration WS）。
 * 消息形态：`{kind:"state", state}`（连接建立全量快照）+ `{kind:"event", event}`（增量）。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectWorkflowEvents(
  runId: string,
  onMessage: (message: WorkflowWsMessage) => void,
  onStatusChange?: (connected: boolean) => void,
): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/workflow/${encodeURIComponent(runId)}`;
  return connectSocket(url, token, { onEvent: onMessage, onStatusChange }, {
    classify: classifyWorkflowFrame,
    coalescible: () => false,
  });
}
