// 缓存命中展示档位（ADR-016 D5）：默认「详细」，偏好落 localStorage，
// 通过 useSyncExternalStore 广播，保证设置页切换后已挂载的展示面立即跟上。

import { useSyncExternalStore } from "react";

/** `concise` 只显示百分比；`detailed` 额外提供三桶明细（tooltip）。 */
export type UsageDisplayMode = "concise" | "detailed";

const STORAGE_KEY = "ava.usage-display";
export const DEFAULT_USAGE_DISPLAY_MODE: UsageDisplayMode = "detailed";

function readMode(): UsageDisplayMode {
  try {
    return localStorage.getItem(STORAGE_KEY) === "concise" ? "concise" : DEFAULT_USAGE_DISPLAY_MODE;
  } catch {
    // 隐私模式等禁用存储场景：按默认档展示，不阻断渲染。
    return DEFAULT_USAGE_DISPLAY_MODE;
  }
}

let current = readMode();
const listeners = new Set<() => void>();

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** 写入偏好并广播（设置页「用量统计 → 缓存命中展示」调用）。 */
export function setUsageDisplayMode(mode: UsageDisplayMode): void {
  if (mode === current) return;
  current = mode;
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // 存储不可用时仅内存生效。
  }
  listeners.forEach((listener) => listener());
}

/** 订阅展示档位（展示面与设置页共用同一入口）。 */
export function useUsageDisplayMode(): UsageDisplayMode {
  return useSyncExternalStore(subscribe, () => current, () => DEFAULT_USAGE_DISPLAY_MODE);
}
