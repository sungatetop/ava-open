// connectEvents(WS) 订阅 → 回调分派，含断连自动重连。
// 端点解析：注入全局（__AVA_WS__）→ Vite env → 从 HTTP 基址推导（同 host:port）。
// 子协议：["ava", <token>]（见 ava-app-design.md 第 3 节鉴权）。

import type { EngineEvent } from "./types/engine";
import type { BrowserDispatch } from "./types/browser";
import type { OrchestrationEvent } from "./types/orchestration";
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

export interface EventHandlers {
  onEvent?: (event: EngineEvent) => void;
  onStatusChange?: (connected: boolean) => void;
  onError?: (error: Event) => void;
  /** 收到 server 下发的内置浏览器命令帧（browser_cmd_request）。 */
  onBrowserCmdRequest?: (dispatch: BrowserDispatch) => void;
}

export interface EventConnection {
  close: () => void;
  connected: () => boolean;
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
function isTeamMemberDelta(data: EngineEvent & { type: string }): boolean {
  if (data.type !== "notice") return false;
  const notice = data as unknown as { kind?: string; text?: string };
  if (notice.kind !== "team_member_event") return false;
  try {
    const inner = JSON.parse(notice.text ?? "") as { event?: { type?: string } };
    return inner.event?.type !== undefined && COALESCIBLE_EVENTS.has(inner.event.type);
  } catch {
    return false;
  }
}

/**
 * 通用 WS 连接：建立 socket、断连自动重连、消息回调分派。
 */
function connectSocket(
  url: string,
  token: string,
  handlers: EventHandlers,
  // 合帧判定谓词：缺省按顶层 delta 类型（会话流）；团队流传入 isTeamMemberDelta。
  isCoalescible: (data: EngineEvent & { type: string }) => boolean = (data) =>
    COALESCIBLE_EVENTS.has(data.type),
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
  let pendingDeltas: EngineEvent[] = [];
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
      let data: EngineEvent & { type: string };
      try {
        data = JSON.parse(msg.data as string) as EngineEvent & { type: string };
      } catch (err) {
        console.error("[events] 解析事件失败:", err);
        return;
      }
      if ((data as { type: string }).type === "browser_cmd_request") {
        const dispatch = data as unknown as BrowserDispatch & { type: string };
        handlers.onBrowserCmdRequest?.(dispatch);
        return;
      }
      // 流式增量走合帧缓冲；其余事件先冲刷缓冲再派发，严格保持全局事件顺序。
      if (isCoalescible(data)) {
        pendingDeltas.push(data);
        if (flushHandle === null) {
          flushHandle = window.requestAnimationFrame(flushDeltas);
        }
        return;
      }
      flushDeltas();
      handlers.onEvent?.(data as EngineEvent);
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

  return {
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
    },
    connected: () => conn.connected,
  };
}

/**
 * 订阅某会话的事件流，自动断连重连。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectEvents(sessionId: string, handlers: EventHandlers): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/session/${encodeURIComponent(sessionId)}`;
  return connectSocket(url, token, handlers);
}

/**
 * 订阅全局渠道事件流（`/ws/events`），常驻连接。
 * 事件类型：`sessions_changed`（新建渠道会话）、`session_update`（渠道新消息）。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectGlobalEvents(handlers: EventHandlers): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/events`;
  return connectSocket(url, token, handlers);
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
  handlers: EventHandlers,
): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/agent-teams/${encodeURIComponent(teamId)}`;
  return connectSocket(url, token, handlers, isTeamMemberDelta);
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
  // connectSocket 仅做 JSON 解析透传，此处断言到通用事件签名。
  return connectSocket(url, token, {
    onEvent: onEvent as unknown as EventHandlers["onEvent"],
    onStatusChange,
  });
}

/**
 * 订阅工作流 run 事件流（`/ws/workflow/{runId}`，独立于 orchestration WS）。
 * 消息形态：`{kind:"state", state}`（连接建立全量快照）+ `{kind:"event", event}`（增量）。
 * 返回句柄，调用 close() 停止订阅与重连。
 */
export function connectWorkflowEvents(
  runId: string,
  onMessage: (message: unknown) => void,
  onStatusChange?: (connected: boolean) => void,
): EventConnection {
  const wsBase = resolveWsBase();
  const token = resolveToken();
  const url = `${wsBase}/ws/workflow/${encodeURIComponent(runId)}`;
  // connectSocket 仅做 JSON 解析透传，此处以 unknown 透传（store 侧按 kind 收窄）。
  return connectSocket(url, token, {
    onEvent: onMessage as unknown as EventHandlers["onEvent"],
    onStatusChange,
  });
}
