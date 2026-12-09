// 窗口关闭确认共享状态：TitleBar 关闭按钮与系统关闭拦截（useCloseConfirmation）
// 共用同一确认弹窗，保证任何关闭入口都经过确认流程。
import { create } from "zustand";

interface CloseConfirmState {
  confirmOpen: boolean;
  runningCount: number;
  openConfirm: (runningCount: number) => void;
  closeConfirm: () => void;
}

export const useCloseConfirmStore = create<CloseConfirmState>((set) => ({
  confirmOpen: false,
  runningCount: 0,
  openConfirm: (runningCount) => set({ confirmOpen: true, runningCount }),
  closeConfirm: () => set({ confirmOpen: false }),
}));
