// 实时转写 WS 客户端（/v1/stt/realtime 桥，见 docs/ava-audio/design/ava-stt-design.md §5.2/§6.1）。
// 端点解析与鉴权子协议对齐 events.ts（__AVA_WS__ / ["ava", token]）；
// 上行二进制帧 = 16kHz PCM16 分片，文本帧 = 控制消息（commit/stop）；
// 下行 JSON 事件见 SttRealtimeEvent。浏览器原生 WebSocket，短会话制
// （每次实时对话一条连接），不自动重连——由用户再次点击重新发起。

import type { SttRealtimeEvent } from "../types/stt";
import { getSessionToken, httpBase, wsBaseFromHttp } from "./client";

function resolveWsBase(): string {
  if (typeof window !== "undefined" && window.__AVA_WS__) {
    return window.__AVA_WS__;
  }
  if (import.meta.env.VITE_AVA_WS) {
    return import.meta.env.VITE_AVA_WS;
  }
  // 缺省从 HTTP 基址推导（同 host:port），与 events.ts 同源（UX 缺陷 F7）。
  return wsBaseFromHttp(httpBase);
}

function resolveToken(): string {
  if (typeof window !== "undefined" && window.__AVA_TOKEN__) {
    return window.__AVA_TOKEN__;
  }
  if (import.meta.env.VITE_AVA_TOKEN) {
    return import.meta.env.VITE_AVA_TOKEN;
  }
  // 浏览器端回退账号级 session_token（与 events.ts / HTTP 客户端同源）。
  return getSessionToken() || "";
}

export interface RealtimeHandle {
  /** 上行一段 16kHz 单声道 PCM16 字节。 */
  sendAudio: (pcm: ArrayBuffer) => void;
  /** 结束会话：server 桥会回 final 或 error 后关闭连接。 */
  stop: () => void;
  /** 立即关闭连接（取消用）。 */
  close: () => void;
}

export function connectRealtime(handlers: {
  onEvent: (event: SttRealtimeEvent) => void;
  onOpen?: () => void;
  onClose?: () => void;
}): RealtimeHandle {
  const token = resolveToken();
  const protocols = token ? ["ava", token] : undefined;
  const socket = new WebSocket(`${resolveWsBase()}/v1/stt/realtime`, protocols);
  socket.binaryType = "arraybuffer";

  socket.onopen = () => handlers.onOpen?.();
  socket.onmessage = (msg) => {
    if (typeof msg.data !== "string") return;
    try {
      handlers.onEvent(JSON.parse(msg.data) as SttRealtimeEvent);
    } catch (err) {
      console.error("[stt-realtime] 事件解析失败:", err);
    }
  };
  socket.onclose = () => handlers.onClose?.();
  socket.onerror = () => {
    // onerror 后 onclose 必然触发，错误上报统一走 onclose/onEvent。
  };

  return {
    sendAudio: (pcm) => {
      if (socket.readyState === WebSocket.OPEN) socket.send(pcm);
    },
    stop: () => {
      if (socket.readyState === WebSocket.OPEN) {
        socket.send(JSON.stringify({ type: "stop" }));
      }
    },
    close: () => {
      if (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING) {
        socket.close();
      }
    },
  };
}
