// 内置浏览器事件中枢：监听 Tauri 事件（browser-interaction / browser-page-state-changed /
// browser-element-picked / browser-picker-disabled），联动 browserStore 与元素拾取 store。

import { useEffect } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useBrowserStore } from "../store/browserStore";
import { useCanvasStore } from "../store/canvasStore";
import { useBrowserElementStore } from "../store/browserElementStore";
import type { BrowserElementReference } from "../types/browser";

interface InteractionPayload {
  type: string;
  payload: { tab_id?: string; url?: string };
}

export function useBrowserIntegration(): void {
  useEffect(() => {
    // 非 Tauri 环境（纯浏览器访问 Vite dev server）无 __TAURI_INTERNALS__，
    // listen/invoke 会抛 transformCallback TypeError；内置浏览器联动本就依赖
    // 原生 webview，直接跳过注册。
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;

    const unlisteners: Array<() => void> = [];
    let cancelled = false;

    // 注册监听：若 effect 已清理（cancelled），立即解除。
    // 修复泄漏：此前 cancelled 后 listen 才 resolve 的监听器既不 push 也不解除，
    // BrowserView 每次重挂载都会泄漏一组监听器，导致一次拾取事件被消费多次（元素重复添加）。
    const register = (un: () => void) => {
      if (cancelled) un();
      else unlisteners.push(un);
    };

    const setup = async () => {
      const win = getCurrentWebviewWindow();

      // 浏览器交互（open / close_tab / navigate / reload / go_back / go_forward / picker_*）
      const unInteraction = await listen<InteractionPayload>("browser-interaction", (event) => {
        const { type, payload } = event.payload || {};
        const tabId = payload?.tab_id;
        const url = payload?.url;
        const store = useBrowserStore.getState();

        switch (type) {
          case "open": {
            const canvas = useCanvasStore.getState();
            if (tabId && store.tabs.some((t) => t.id === tabId)) {
              store.switchTab(tabId);
              if (url) store.updateTab(tabId, { url, isLoading: true });
              canvas.switchArtifact(tabId);
            } else {
              store.addTab(url || "about:blank", tabId);
              if (tabId) {
                // Canvas 标签与 browser tab 同 id（对齐 autoMountAndExecute）：
                // 补建 browser artifact 并激活，否则 Canvas 标签栏无新标签、
                // 内容在原窗格"原地切换"而标签不出现。
                canvas.setArtifact({ id: tabId, title: "新标签页", type: "browser", content: "" });
              }
            }
            break;
          }
          case "close_tab":
            if (tabId) store.closeTab(tabId);
            break;
          case "navigate": {
            const target = tabId || store.activeTabId || "";
            if (target && typeof url === "string" && url) {
              store.updateTab(target, { url, isLoading: true });
            }
            break;
          }
          case "reload":
          case "go_back":
          case "go_forward": {
            const target = tabId || store.activeTabId || "";
            if (target) store.updateTab(target, { isLoading: true });
            break;
          }
          default:
            break;
        }
      });
      register(unInteraction);

      // 页面状态变化（加载/URL/标题）
      const unPageState = await listen<{
        tab_id: string;
        url?: string;
        title?: string;
        is_loading?: boolean;
      }>("browser-page-state-changed", (event) => {
        const { tab_id, url, title, is_loading } = event.payload || {};
        if (!tab_id) return;
        const updates: Record<string, unknown> = {};
        if (typeof url === "string" && url) updates.url = url;
        if (typeof title === "string" && title) updates.title = title;
        if (typeof is_loading === "boolean") updates.isLoading = is_loading;
        if (Object.keys(updates).length > 0) useBrowserStore.getState().updateTab(tab_id, updates);
      });
      register(unPageState);

      // 元素拾取：添加到 pendingElements 供对话 pill 使用
      const unPicked = await listen<{
        tab_id: string;
        element?: {
          tagName?: string;
          selector?: string;
          xpath?: string;
          text?: string;
          innerText?: string;
          outerHTML?: string;
          url?: string;
        };
        timestamp?: number;
      }>("browser-element-picked", (event) => {
        const { tab_id, element, timestamp } = event.payload || {};
        if (!element) return;
        const tab = useBrowserStore.getState().tabs.find((t) => t.id === tab_id);
        const ref: BrowserElementReference = {
          id: `browser-el-${timestamp || Date.now()}`,
          tabId: tab_id,
          url: element.url || tab?.url || "",
          tagName: element.tagName || "",
          selector: element.selector || "",
          xpath: element.xpath,
          text: element.text || "",
          outerHTML: element.outerHTML || "",
          innerText: element.innerText || "",
          timestamp: timestamp || Date.now(),
        };
        useBrowserElementStore.getState().addElement(ref);
      });
      register(unPicked);

      // 拾取器禁用（Esc 取消）
      const unPickerDisabled = await listen("browser-picker-disabled", () => {
        useBrowserElementStore.getState().setPickerMode(false);
      });
      register(unPickerDisabled);

      void win;
    };

    setup();

    return () => {
      cancelled = true;
      unlisteners.forEach((fn) => fn());
    };
  }, []);
}
