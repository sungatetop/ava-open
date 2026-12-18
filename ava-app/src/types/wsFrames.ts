// WS 帧契约（前端连接层）：各端点下发 JSON 帧的形状。
//
// 会话流帧（SessionFrame）承载 engine.ts 的 EngineEvent 并叠加连接层控制帧；
// 全局流帧（GlobalEvent）是跨模块广播（渠道 / 群聊 / butler / 通知中心），
// 与会话流互不重叠。二者均由连接层（events.ts）按端点泛型指定，消费端
// 以判别式（`type` / `kind`）直接收窄，不做类型转换。

import type { BrowserDispatch } from "./browser";
import type { ButlerStreamEntry } from "./butler";
import type { CuaPreviewEvent } from "./cuaPreview";
import type { EngineEvent } from "./engine";
import type { Group, GroupMessage } from "./group";

/** 连接建立握手帧（会话流与全局流连接成功后先发一帧）。 */
export interface ConnectedFrame {
  type: "connected";
}

/** 服务端广播 Lagged 丢帧信号（会话流；count 为被丢弃的帧数）。 */
export interface EventsDroppedFrame {
  type: "events_dropped";
  count: number;
}

/** 内置浏览器命令帧（会话流兜底投递 / 全局流常驻通道）。 */
export type BrowserCmdFrame = { type: "browser_cmd_request" } & BrowserDispatch;

/** 会话 WS 帧：引擎事件 + 连接层控制帧 + 浏览器命令帧。 */
export type SessionFrame = EngineEvent | ConnectedFrame | EventsDroppedFrame | BrowserCmdFrame;

/** 通知对象本体（square 通知中心经 ava-server 透传；字段宽松，消费端做边界校验）。 */
export interface NotificationPayload {
  /** 通知对象本体用 id；square 总线帧用 notification_id（二者择一）。 */
  id?: string;
  notification_id?: string;
  title?: string;
  body?: string;
  level?: string;
  category?: string;
  link?: string | null;
  payload?: string | null;
  /** Unix 秒。 */
  published_at?: number;
  expire_at?: number | null;
  read_at?: number | null;
}

/**
 * 全局流业务帧（`/ws/events`）：渠道新会话/新消息、同事群聊、butler 状态与
 * 通知中心广播。镜像 ava-server 各发射点（channels / group_chat / butler /
 * notifications）的 JSON 形状。
 */
export type GlobalMessage =
  | { type: "sessions_changed" }
  | { type: "session_update"; session_id: string; session_type: string }
  | { type: "notification.created"; payload: NotificationPayload }
  | { type: "notification.revoked"; payload: NotificationPayload }
  | { type: "group_message"; group_id: string; message: GroupMessage }
  | { type: "group_invitation"; group: Group }
  | { type: "group_event"; group_id: string; event_type: string; payload?: unknown }
  | { type: "groups_changed" }
  | {
      type: "butler_conversation";
      entry: ButlerStreamEntry;
      suggestion?: string | null;
      /** 提案收益/成本（A3-3；缺省不展示提案按钮）。 */
      benefit?: string | null;
      cost?: string | null;
      butler_session_id?: string | null;
    }
  | {
      type: "butler_notice";
      level?: string;
      title?: string;
      body?: string;
      session_id?: string | null;
      suggestion?: string | null;
      butler_session_id?: string | null;
      /** 服务端时间戳（毫秒字符串）。 */
      ts?: string;
      /** 聚合摘要（窗口内多条合并）。 */
      aggregated?: boolean;
    }
  | { type: "butler_activation"; state: string; reason?: string | null; ts?: string }
  /** CUA 预览（ADR-015）：订阅窗口截图投喂，形状见 cuaPreview.ts。 */
  | CuaPreviewEvent;

/** 全局 WS 帧：业务帧 + 连接握手帧 + 浏览器命令帧（无会话视图时的常驻兜底通道）。 */
export type GlobalEvent = GlobalMessage | ConnectedFrame | BrowserCmdFrame;

/** 群聊事件子集（groupStore.handleEvent 消费面）。 */
export type GroupEvent = Extract<
  GlobalEvent,
  { type: "group_message" | "group_invitation" | "group_event" | "groups_changed" }
>;
