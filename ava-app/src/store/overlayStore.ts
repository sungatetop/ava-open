/**
 * 管家对话的「所在位置」状态（不是第二个对话实例）。
 *
 * `page`  → 对话在管家视图里正常铺开（默认）；
 * `float` → 同一份对话被搬到浮窗里，管家视图让位显示占位；
 * `pill`  → 浮窗收起为胶囊，对话仍归属浮窗（点胶囊恢复）。
 *
 * 关键约束：任何时刻只有一个 `ButlerConversation` 实例在渲染，切换形态 =
 * 搬家而不是复制——这样草稿、滚动位置、订阅都不会分叉。
 * 位置与尺寸持久化到 localStorage，窗口尺寸变化时由 `GlobalOverlay` 钳制。
 */

import { create } from "zustand";

export type OverlayMode = "page" | "float" | "pill";

export interface OverlayRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 浮窗最小尺寸（正文 + 输入区可读）。 */
export const OVERLAY_MIN_W = 340;
export const OVERLAY_MIN_H = 260;

const RECT_KEY = "ava.overlay.butler.rect";

/** 默认位置：右下角。 */
function defaultRect(): OverlayRect {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const w = 420;
  const h = Math.min(520, Math.max(OVERLAY_MIN_H, vh - 160));
  return { x: Math.max(0, vw - w - 24), y: Math.max(48, vh - h - 24), w, h };
}

/** 读取持久化的位置尺寸（缺失/损坏回退默认）。 */
function loadRect(): OverlayRect {
  try {
    const raw = localStorage.getItem(RECT_KEY);
    if (!raw) return defaultRect();
    const parsed = JSON.parse(raw) as Partial<OverlayRect>;
    const base = defaultRect();
    const num = (v: unknown, fallback: number) =>
      typeof v === "number" && Number.isFinite(v) ? v : fallback;
    return {
      x: num(parsed.x, base.x),
      y: num(parsed.y, base.y),
      w: Math.max(OVERLAY_MIN_W, num(parsed.w, base.w)),
      h: Math.max(OVERLAY_MIN_H, num(parsed.h, base.h)),
    };
  } catch {
    return defaultRect();
  }
}

function saveRect(rect: OverlayRect): void {
  try {
    localStorage.setItem(RECT_KEY, JSON.stringify(rect));
  } catch (err) {
    console.debug("[overlay] 浮窗位置持久化失败:", err);
  }
}

interface OverlayState {
  mode: OverlayMode;
  rect: OverlayRect;
  /** 浮到浮窗（从页面或胶囊）。 */
  floatOut: () => void;
  /** 收回页面（浮窗 / 胶囊 → 管家视图内）。 */
  toPage: () => void;
  /** 收起为胶囊。 */
  toPill: () => void;
  /** 更新位置尺寸（拖拽/缩放过程中高频调用，内部落盘）。 */
  setRect: (patch: Partial<OverlayRect>) => void;
}

export const useOverlayStore = create<OverlayState>((set) => ({
  mode: "page",
  rect: loadRect(),

  floatOut: () => set({ mode: "float" }),
  toPage: () => set({ mode: "page" }),
  toPill: () => set({ mode: "pill" }),

  setRect: (patch) =>
    set((s) => {
      const next: OverlayRect = {
        x: patch.x ?? s.rect.x,
        y: patch.y ?? s.rect.y,
        w: Math.max(OVERLAY_MIN_W, patch.w ?? s.rect.w),
        h: Math.max(OVERLAY_MIN_H, patch.h ?? s.rect.h),
      };
      saveRect(next);
      return { rect: next };
    }),
}));
