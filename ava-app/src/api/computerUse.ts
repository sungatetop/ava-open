// Computer Use（屏幕控制）API。
// 对接 ava-server 的 /v1/computer-use/settings（开关读写）与
// /v1/computer-use/consents（每应用授权，ADR-003）。

import { api } from "./client";

/** Computer Use 开关状态。 */
export interface ComputerUseSettings {
  /** 是否暴露 Computer Use 工具面（`computer` 原子工具与语义桌面工具）。 */
  enabled: boolean;
  /** 是否允许系统级键鼠注入；关闭时键鼠类 action 被拒绝，截图/等待不受限。 */
  system_input_enabled: boolean;
  /** 订阅窗口预览投喂（ADR-015）：运行期间经全局流推送截图帧到悬浮窗。 */
  preview_enabled: boolean;
}

/** macOS 桌面控制权限状态（非 macOS 平台两项均为 true）。 */
export interface ComputerPermissionStatus {
  accessibility: boolean;
  screenRecording: boolean;
}

/** 一条每应用授权记录（`app_key` 为规范化 exe 路径）。 */
export interface AppConsentEntry {
  app_key: string;
  decision: "allow" | "deny";
  scope: "session" | "always";
  app_id: string;
  exe_path: string;
  updated_at: string;
}

export const computerUseApi = {
  /** 读取 Computer Use 开关状态。 */
  get: () => api.get<ComputerUseSettings>("/v1/computer-use/settings"),
  /** 只读查询 macOS 辅助功能与屏幕录制权限，不触发系统授权弹窗。 */
  getPermissions: () =>
    api.get<ComputerPermissionStatus>("/v1/computer-use/permissions"),
  /** 写入 Computer Use 开关状态（两字段均可选，至少提供一个）。 */
  update: (patch: Partial<ComputerUseSettings>) =>
    api.put<ComputerUseSettings>("/v1/computer-use/settings", patch),
  /** 列出每应用授权记录。 */
  listConsents: () => api.get<{ apps: AppConsentEntry[] }>("/v1/computer-use/consents"),
  /** 撤销单个应用的授权（`app_key` 含 `/`，须 encodeURIComponent）。 */
  removeConsent: (appKey: string) =>
    api.delete<{ ok: boolean }>(
      `/v1/computer-use/consents/${encodeURIComponent(appKey)}`
    ),
  /** 清空全部授权记录。 */
  clearConsents: () => api.delete<{ ok: boolean }>("/v1/computer-use/consents"),
  /** 重试失败态预览订阅（ADR-015：minimized/capture_error 恢复入口）。 */
  retryPreview: (windowKey: string) =>
    api.post<{ ok: boolean }>(
      `/v1/computer-use/previews/${encodeURIComponent(windowKey)}/retry`
    ),
  /** 手动关闭预览订阅（悬浮窗卡片关闭按钮）。 */
  dismissPreview: (windowKey: string) =>
    api.delete<{ ok: boolean }>(
      `/v1/computer-use/previews/${encodeURIComponent(windowKey)}`
    ),
  /** 钉住/取消钉住预览订阅（悬浮窗「固定」按钮：豁免空闲/回合结束/驱逐）。 */
  setPreviewPinned: (windowKey: string, pinned: boolean) =>
    api.post<{ ok: boolean }>(
      `/v1/computer-use/previews/${encodeURIComponent(windowKey)}/pin`,
      { pinned }
    ),
};
