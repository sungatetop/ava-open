import { create } from "zustand";

/**
 * 服务连接状态（UX 走查 B-2 错误可见性）。
 *
 * 全局常驻 WS 通道（/ws/events）是「服务是否可达」的单一信号：会话流/全局流/
 * HTTP 都指向同一 ava-server，边车不可用时全局流必然断连。不逐条跟踪连接池的
 * 各会话流——LRU 淘汰 / 主动 close 会产生「在线却报断连」的误报。
 * AppShell 顶部横幅消费：断连时透出「正在自动重试」，重连成功自动消失。
 */
interface ConnectionState {
  /** null = 尚未建立过连接（首屏不横幅）；false = 断连重试中；true = 已连接。 */
  globalStream: boolean | null;
  /** 全局流 onStatusChange 驱动（chatStore::initGlobalEvents）。 */
  setGlobalStreamConnected: (connected: boolean) => void;
}

export const useConnectionStore = create<ConnectionState>((set) => ({
  globalStream: null,
  setGlobalStreamConnected: (connected) => set({ globalStream: connected }),
}));
