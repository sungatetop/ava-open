// 浏览器控制（Browser Control）API。
// 对接 ava-server 的 /v1/browser/* 端点：
//  - /v1/browser/status|start|stop|command：外部 Chrome 扩展桥（BrowserControl*）。
//  - /v1/browser/result|event：内置浏览器（BuiltinBrowser*）结果回传与状态上报。

import { api } from "./client";

/** daemon 状态。 */
export interface BrowserDaemonStatus {
  running: boolean;
  pid: number | null;
  port: number;
  extension_connected: boolean;
  extension_version: string | null;
  /** 浏览器控制功能开关（app-settings.json browser.enabled）。 */
  enabled: boolean;
}

export interface BrowserCommandResult {
  ok: boolean;
  data?: unknown;
  error?: string | null;
}

/** 内置浏览器命令结果回传载荷（POST /v1/browser/result）。 */
export interface BrowserReportResultPayload {
  request_id: string;
  ok: boolean;
  data?: unknown;
  error?: string | null;
}

/** 内置浏览器页面状态上报载荷（POST /v1/browser/event）。 */
export interface BrowserReportEventPayload {
  type: string;
  payload: Record<string, unknown>;
}

/** 检测到的本机浏览器（GET /v1/browser/browsers）。 */
export interface DetectedBrowser {
  id: "chrome" | "edge";
  name: string;
  extensions_url: string;
  detected: boolean;
  exe: string | null;
}

/** 扩展包安装结果（POST /v1/browser/install-package）。 */
export interface BrowserInstallResult {
  path: string;
  version: string;
  updated: boolean;
  ok?: boolean;
  error?: string;
}

export const browserApi = {
  /** 查询 daemon 状态。 */
  status: () => api.get<BrowserDaemonStatus>("/v1/browser/status"),

  /** 启动 daemon。 */
  start: () => api.post<{ ok: boolean; pid?: number; error?: string }>("/v1/browser/start"),

  /** 停止 daemon。 */
  stop: () => api.post<{ ok: boolean; error?: string }>("/v1/browser/stop"),

  /** 检测本机支持的浏览器。 */
  browsers: () => api.get<{ browsers: DetectedBrowser[] }>("/v1/browser/browsers"),

  /** 安装扩展包到数据目录稳定路径（按版本幂等）。 */
  installPackage: () =>
    api.post<BrowserInstallResult>("/v1/browser/install-package"),

  /** 打开指定浏览器的扩展管理页。 */
  openExtensionsPage: (browser: DetectedBrowser["id"]) =>
    api.post<{ ok: boolean; error?: string }>("/v1/browser/open-extensions", { browser }),

  /** 向 daemon 提交命令。 */
  command: (action: string, params: Record<string, unknown> = {}) =>
    api.post<BrowserCommandResult>("/v1/browser/command", { action, params }),

  /** 内置浏览器：回传命令执行结果，按 request_id 回填后端 oneshot。 */
  reportResult: (payload: BrowserReportResultPayload) =>
    api.post<{ ok: boolean }>("/v1/browser/result", payload),

  /** 内置浏览器：上报页面状态（tab_loaded / snapshot_stale / element_picked 等）。 */
  reportEvent: (payload: BrowserReportEventPayload) =>
    api.post<{ ok: boolean }>("/v1/browser/event", payload),
};
