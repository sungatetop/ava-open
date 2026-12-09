import { create } from "zustand";
import { ToastMessage, ToastType } from "../types/ui";

interface ToastState {
  toasts: ToastMessage[];
  addToast: (type: ToastType, title: string, message: string) => void;
  removeToast: (id: string) => void;
}

/** toast 消息统一中文语义：剥离 Error 英文前缀与 URL 等接口细节，避免向用户暴露内部实现。 */
function normalizeMessage(message: string): string {
  const cleaned = message
    .replace(/^Error\s*:\s*/, "")
    .replace(/https?:\/\/\S+/gi, "")
    .replace(/\s{2,}/g, " ")
    .trim();
  return cleaned || "操作失败，请稍后重试。";
}

export const useToastStore = create<ToastState>((set) => ({
  toasts: [],
  addToast: (type, title, message) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    set((state) => ({
      toasts: [...state.toasts, { id, type, title, message: normalizeMessage(message) }],
    }));
    setTimeout(() => {
      set((state) => ({ toasts: state.toasts.filter((t) => t.id !== id) }));
    }, 4000);
  },
  removeToast: (id) =>
    set((state) => ({ toasts: state.toasts.filter((t) => t.id !== id) })),
}));
