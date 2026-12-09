import { create } from "zustand";

/**
 * 原生 Webview 遮罩计数：内置浏览器是 Tauri 原生 Webview（原生层恒在 DOM 之上，
 * z-index 无法覆盖），任何 body 级全屏浮层（Modal/MediaViewer 等）打开期间必须
 * 把 webview 隐藏（BrowserView 的 isOverlayBlocked）。用计数而非布尔，避免多个
 * 浮层叠加时（如模态框上再开菜单）其中一个关闭就把 webview 提前放回。
 */
interface NativeOverlayState {
  /** 当前打开的全屏浮层数量。 */
  count: number;
  push: () => void;
  pop: () => void;
}

export const useNativeOverlayStore = create<NativeOverlayState>((set) => ({
  count: 0,
  push: () => set((s) => ({ count: s.count + 1 })),
  pop: () => set((s) => ({ count: Math.max(0, s.count - 1) })),
}));
