/**
 * CUA 预览悬浮窗状态（ADR-015）：订阅窗口截图投喂的窗口态集合。
 *
 * 悬浮窗是独立 Tauri WebviewWindow（独立 JS 上下文），store 实例与主窗口
 * 互不共享；两窗口各自经全局流连接消费 `cua_preview_*` 事件（主窗口由
 * chatStore.initGlobalEvents 转发，悬浮窗壳自建连接）。LRU 上限 3、计时
 * 终止（空闲/回合倒计时）、失败恢复全部由 ava-server 保证，本 store 只做
 * 投影：终态事件（stopped / evicted）移除卡片，失败态（failed）保留可重试。
 */

import { create } from "zustand";

import { computerUseApi } from "../api/computerUse";
import { useToastStore } from "./toastStore";
import type { CuaPreviewEvent, PreviewWindowState } from "../types/cuaPreview";

/** 判别一条 toast 的 api 错误消息（与 chatStore 失败提示同风格）。 */
function apiErrorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

interface CuaPreviewStoreState {
  /** 订阅窗口态（windowKey → 卡片状态）。 */
  previews: Record<string, PreviewWindowState>;
  /** 全局流事件入口：判别式收窄五元事件并投影到窗口态。 */
  handleEvent: (event: CuaPreviewEvent) => void;
  /** 失败态重试（后端按 app_id/window_title 重定位并重建订阅）。 */
  retry: (windowKey: string) => Promise<void>;
  /** 用户关闭卡片（后端 stop_entry("dismissed")，随后 stopped 事件移除）。 */
  dismiss: (windowKey: string) => Promise<void>;
  /** 钉住/取消钉住（后端豁免空闲、回合结束与 LRU 驱逐，事件回写状态）。 */
  setPinned: (windowKey: string, pinned: boolean) => Promise<void>;
}

export const useCuaPreviewStore = create<CuaPreviewStoreState>((set) => ({
  previews: {},

  handleEvent: (event) =>
    set((state) => {
      switch (event.type) {
        case "cua_preview_started":
          return {
            previews: {
              ...state.previews,
              [event.windowKey]: {
                windowKey: event.windowKey,
                title: event.title,
                pid: event.pid,
                appId: event.appId,
                width: event.width,
                height: event.height,
                // 原始尺寸由首个 frame 事件刷新，登记时先以压缩尺寸兜底。
                originalWidth: event.width,
                originalHeight: event.height,
                jpeg: "",
                seq: -1,
                state: "live",
                reason: null,
                pinned: false,
              },
            },
          };
        case "cua_preview_frame": {
          const current = state.previews[event.windowKey];
          // 乱序/重复帧丢弃（seq 单调递增）。
          if (!current || event.seq <= current.seq) return state;
          return {
            previews: {
              ...state.previews,
              [event.windowKey]: {
                ...current,
                title: event.title,
                width: event.width,
                height: event.height,
                originalWidth: event.originalWidth,
                originalHeight: event.originalHeight,
                jpeg: event.jpeg,
                seq: event.seq,
                state: "live",
                reason: null,
              },
            },
          };
        }
        case "cua_preview_failed": {
          const current = state.previews[event.windowKey];
          if (!current) return state;
          return {
            previews: {
              ...state.previews,
              [event.windowKey]: { ...current, state: "failed", reason: event.reason },
            },
          };
        }
        case "cua_preview_pinned": {
          const current = state.previews[event.windowKey];
          if (!current || current.pinned === event.pinned) return state;
          return {
            previews: {
              ...state.previews,
              [event.windowKey]: { ...current, pinned: event.pinned },
            },
          };
        }
        case "cua_preview_stopped":
        case "cua_preview_evicted": {
          // 终态：后端已移除订阅，卡片同步消失。
          if (!(event.windowKey in state.previews)) return state;
          const next = { ...state.previews };
          delete next[event.windowKey];
          return { previews: next };
        }
      }
    }),

  retry: async (windowKey) => {
    try {
      await computerUseApi.retryPreview(windowKey);
      // 重建成功后经 stopped(关闭旧订阅) + started(可能的新 windowKey) 收敛。
    } catch (err) {
      useToastStore.getState().addToast("error", "重试预览失败", apiErrorMessage(err));
    }
  },

  dismiss: async (windowKey) => {
    try {
      await computerUseApi.dismissPreview(windowKey);
    } catch (err) {
      useToastStore.getState().addToast("error", "关闭预览失败", apiErrorMessage(err));
    }
  },

  setPinned: async (windowKey, pinned) => {
    try {
      await computerUseApi.setPreviewPinned(windowKey, pinned);
      // 状态由 cua_preview_pinned 事件回写（主窗口与悬浮窗各自消费同一事件）。
    } catch (err) {
      useToastStore.getState().addToast("error", "设置预览固定失败", apiErrorMessage(err));
    }
  },
}));
