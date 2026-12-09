import { useEffect, useRef, useLayoutEffect } from "react";
import { Webview } from "@tauri-apps/api/webview";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { LogicalPosition, LogicalSize } from "@tauri-apps/api/window";
import { useBrowserStore } from "../../store/browserStore";
import { BrowserToolbar } from "./BrowserToolbar";
import { BrowserTab } from "./BrowserTab";
import {
  BrowserPage,
  diagLog,
  getBrowserPage,
  registerBrowserPage,
  unregisterBrowserPage,
} from "../../utils/browserPage";
import { useBrowserCommands } from "../../hooks/useBrowserCommands";
import { useBrowserIntegration } from "../../hooks/useBrowserIntegration";

interface BrowserViewProps {
  layoutKey?: string;
  /** 有全屏遮罩（全局 Modal/MediaViewer）时把 webview 移出屏幕，避免遮挡交互。 */
  isOverlayBlocked?: boolean;
  /** 左侧交互区避让宽度（像素）。 */
  leftInteractiveInset?: number;
}

/** 内置浏览器核心容器：维护 webview 实例池 + BrowserPage，同步位置尺寸到 DOM 占位符。 */
export function BrowserView({ layoutKey, isOverlayBlocked = false, leftInteractiveInset = 0 }: BrowserViewProps) {
  const { tabs, activeTabId } = useBrowserStore();
  const activeTab = tabs.find((t) => t.id === activeTabId);
  const containerRef = useRef<HTMLDivElement>(null);
  const webviewsRef = useRef<Map<string, Webview>>(new Map());
  const syncIntervalRef = useRef<number | null>(null);
  const activeWebviewRef = useRef<Webview | null>(null);
  const syncingRef = useRef(false);
  const pendingSyncRef = useRef(false);
  const lastRectRef = useRef<{ x: number; y: number; width: number; height: number } | null>(null);
  const visibilityRef = useRef<Map<string, boolean>>(new Map());
  /** 正在创建 webview 的 tab id（同步占位）。React StrictMode（dev 双挂载）或并发
   * effect 会在上一个 `await getByLabel` 挂起期间再次进入创建块；若无同步占位，
   * 会对同一 label 重复 `new Webview`，第二次 create_webview 因 label 已存在失败，
   * 触发 `tauri://error` → 标签显示 "Load failed"。 */
  const creatingRef = useRef<Set<string>>(new Set());
  /** 组件是否已真实卸载：卸载后仍在飞行中的创建不再注册，直接销毁，避免泄漏。 */
  const disposedRef = useRef(false);

  // 启用 server 命令接收（浏览器视图挂载期间）。
  useBrowserCommands(true);
  // 监听 Tauri 浏览器事件（交互 / 页面状态 / 元素拾取）。
  useBrowserIntegration();

  const installNewTabBridge = async (tabId: string) => {
    const page = getBrowserPage(tabId);
    if (page) {
      await page.installNewTabBridge().catch(() => {});
    }
  };

  const syncTabStateFromWebview = async (tabId: string, _wv: Webview, isLoading: boolean) => {
    // URL / 标题优先由 webview 内新标签桥（browser_page_state_changed）上报；
    // 这里用 evalJs 兜底读取真实 document.title / location.href，避免桥脚本
    // 未安装（CSP 拦截 / 导航中断）时标签一直停留在 "Loading..."。
    const updates: { url?: string; title?: string; isLoading: boolean } = { isLoading };
    const page = getBrowserPage(tabId);
    if (page?.webview) {
      const [titleRes, urlRes] = await Promise.allSettled([
        page.evalJs("document.title"),
        page.evalJs("window.location.href"),
      ]);
      if (titleRes.status === "fulfilled" && typeof titleRes.value.data === "string") {
        const t = titleRes.value.data.trim();
        if (t) updates.title = t;
      }
      if (urlRes.status === "fulfilled" && typeof urlRes.value.data === "string") {
        const u = urlRes.value.data.trim();
        if (u) updates.url = u;
      }
    }
    useBrowserStore.getState().updateTab(tabId, updates);
  };

  const doSyncRect = async () => {
    const wv = activeWebviewRef.current;
    const el = containerRef.current;
    if (!wv || !el || !activeTabId) return;

    // 有遮罩时把 webview 移出屏幕隐藏，避免遮挡交互。
    if (isOverlayBlocked) {
      if (visibilityRef.current.get(activeTabId) !== false) {
        await wv.hide().catch(() => {});
        await wv.setPosition(new LogicalPosition(-10000, -10000)).catch(() => {});
        visibilityRef.current.set(activeTabId, false);
      }
      return;
    }

    const rect = el.getBoundingClientRect();
    const next = {
      x: Math.round(rect.x + leftInteractiveInset),
      y: Math.round(rect.y),
      width: Math.round(rect.width - leftInteractiveInset),
      height: Math.round(rect.height),
    };
    if (next.width <= 0 || next.height <= 0) {
      if (visibilityRef.current.get(activeTabId) !== false) {
        await wv.hide().catch(() => {});
        await wv.setPosition(new LogicalPosition(-10000, -10000)).catch(() => {});
        visibilityRef.current.set(activeTabId, false);
      }
      return;
    }
    const prev = lastRectRef.current;
    if (!prev || prev.x !== next.x || prev.y !== next.y || prev.width !== next.width || prev.height !== next.height) {
      await wv.setSize(new LogicalSize(next.width, next.height));
      await wv.setPosition(new LogicalPosition(next.x, next.y));
      lastRectRef.current = next;
    }
    if (visibilityRef.current.get(activeTabId) !== true) {
      await wv.show().catch(() => {});
      visibilityRef.current.set(activeTabId, true);
    }
  };

  const requestSyncRect = () => {
    if (syncingRef.current) {
      pendingSyncRef.current = true;
      return;
    }
    syncingRef.current = true;
    doSyncRect()
      .catch(() => {})
      .finally(() => {
        syncingRef.current = false;
        if (pendingSyncRef.current) {
          pendingSyncRef.current = false;
          requestSyncRect();
        }
      });
  };

  const scheduleSyncBurst = (duration = 1200) => {
    requestSyncRect();
    requestAnimationFrame(() => {
      requestSyncRect();
      requestAnimationFrame(() => requestSyncRect());
    });
    window.setTimeout(() => requestSyncRect(), 50);
    window.setTimeout(() => requestSyncRect(), 150);
    if (syncIntervalRef.current) cancelAnimationFrame(syncIntervalRef.current);
    const startTime = performance.now();
    const animate = (time: number) => {
      requestSyncRect();
      if (time - startTime < duration) {
        syncIntervalRef.current = requestAnimationFrame(animate);
      } else {
        syncIntervalRef.current = null;
      }
    };
    syncIntervalRef.current = requestAnimationFrame(animate);
  };

  // 布局变化触发同步
  useLayoutEffect(() => {
    if (activeTabId && webviewsRef.current.has(activeTabId)) {
      scheduleSyncBurst(800);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layoutKey, activeTabId, isOverlayBlocked]);

  useEffect(() => {
    if (activeTabId && webviewsRef.current.has(activeTabId)) {
      const timer = setTimeout(() => scheduleSyncBurst(1200), 100);
      return () => clearTimeout(timer);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const handleWindowResize = () => scheduleSyncBurst(350);
    window.addEventListener("resize", handleWindowResize);
    return () => window.removeEventListener("resize", handleWindowResize);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 卸载清理
  useEffect(() => {
    return () => {
      // 标记真实卸载（StrictMode 重挂载后由 updateWebviews effect 复位），
      // 飞行中的创建据此放弃注册并销毁，避免泄漏。
      disposedRef.current = true;
      if (syncIntervalRef.current) cancelAnimationFrame(syncIntervalRef.current);
      // 卸载时按 store 现状分流，堵住 updateWebviews「关闭已移除」分支的盲区：
      // 关闭活跃/最后一个浏览器 tab 时 Canvas 同帧切走、本组件同帧卸载，该分支
      // 不会再运行，webview 若不在此销毁会残留屏幕（表现为 tab 关不掉）。
      // - tab 已从 store 移除 → 销毁 webview；
      // - tab 仍在 store（切到非浏览器 artifact 的跨挂载复用场景）→ 隐藏移出屏幕，
      //   重挂载时 getByLabel 复用，避免全部标签重载。
      const liveTabIds = new Set(useBrowserStore.getState().tabs.map((t) => t.id));
      for (const [tabId, wv] of Array.from(webviewsRef.current.entries())) {
        unregisterBrowserPage(tabId);
        if (liveTabIds.has(tabId)) {
          wv.hide().catch(() => {});
          wv.setPosition(new LogicalPosition(-10000, -10000)).catch(() => {});
        } else {
          const wvAny = wv as unknown as { __ava_unlistens?: Array<() => void>; close: () => Promise<void> };
          const unlistens = wvAny.__ava_unlistens;
          if (Array.isArray(unlistens)) unlistens.forEach((fn) => fn());
          wvAny.close().catch(() => {});
        }
      }
      webviewsRef.current.clear();
      visibilityRef.current.clear();
      activeWebviewRef.current = null;
    };
  }, []);

  // 管理 Webview 实例池（tab 列表变化时运行）
  useEffect(() => {
    let isDestroyed = false;
    // 挂载（含 StrictMode 重挂载）时复位卸载标记；真实卸载后本 effect 不再运行。
    disposedRef.current = false;
    const currentWin = getCurrentWebviewWindow();

    const updateWebviews = async () => {
      if (isDestroyed) return;

      // 1. 创建新增的 Webview
      for (const tab of tabs) {
        if (webviewsRef.current.has(tab.id) || creatingRef.current.has(tab.id)) continue;
        creatingRef.current.add(tab.id);
        try {
          const label = `browser-webview-${tab.id}`;
          let wv = await Webview.getByLabel(label);
          if (disposedRef.current) {
            // 组件已真实卸载：不留引用，销毁刚获得的 webview（getByLabel 复用实例已存在，直接关闭）。
            (wv as unknown as { close?: () => Promise<void> } | null)?.close?.().catch(() => {});
            continue;
          }
          const reused = !!wv;
          if (!wv) {
            wv = new Webview(currentWin, label, {
              url: tab.url,
              x: -10000,
              y: -10000,
              width: 800,
              height: 600,
            });
            if (disposedRef.current) {
              // new 出的实例 invoke 仍在飞行，等 created 后再关闭，避免泄漏。
              const pending = wv;
              void (wv as unknown as { once: (e: string, cb: () => void) => Promise<() => void> })
                .once("tauri://created", () => {
                  (pending as unknown as { close: () => Promise<void> }).close().catch(() => {});
                });
              continue;
            }
          }
          webviewsRef.current.set(tab.id, wv);
          // 注册 BrowserPage 并挂载 webview
          const page = new BrowserPage(tab.id);
          registerBrowserPage(page);

          if (tab.id !== activeTabId) {
            wv.hide().catch(() => {});
            wv.setPosition(new LogicalPosition(-10000, -10000)).catch(() => {});
            visibilityRef.current.set(tab.id, false);
          }

          const events = ["tauri://loading-start", "tauri://loading-finished", "tauri://navigation-start", "tauri://navigation-finished"];
          const unlistens: Array<() => void> = [];
          const wvAny = wv as unknown as {
            once: (e: string, cb: () => void) => Promise<() => void>;
            listen: (e: string, cb: (event?: unknown) => void) => Promise<() => void>;
            __ava_unlistens?: Array<() => void>;
            close: () => Promise<void>;
          };
          // created/error 是本地事件（无缓存、同步分发）：必须在任何 await（如
          // page.attach 的 IPC 往返）之前注册，否则 create_webview 响应可能先到达，
          // markReady 丢失 → waitForPage 超时 → "tab not found"。
          // once/listen 对本地事件同步注册（返回的 Promise 随后 resolve 出 unlisten）。
          if (reused) {
            // 复用路径（组件重挂载，Tauri 侧 webview 已存在）不会再触发 created 事件，
            // 直接标记就绪。
            page.markReady();
          } else {
            void wvAny
              .once("tauri://created", () => {
                getBrowserPage(tab.id)?.markReady();
                useBrowserStore.getState().updateTab(tab.id, { isLoading: true });
                void installNewTabBridge(tab.id);
                if (tab.id === activeTabId) scheduleSyncBurst(1200);
                window.setTimeout(() => {
                  void installNewTabBridge(tab.id);
                  void syncTabStateFromWebview(tab.id, wv, false);
                  if (tab.id === activeTabId) scheduleSyncBurst(800);
                }, 4500);
              })
              .then((fn) => {
                if (typeof fn === "function") unlistens.push(fn);
              });
            void wvAny
              .listen("tauri://error", (event?: unknown) => {
                // `tauri://error` 仅在 `new Webview` 的 create_webview invoke 失败时触发
                // （页面导航失败不会触发此事件），payload 为错误信息。
                const payload = (event as { payload?: unknown } | undefined)?.payload;
                const msg = typeof payload === "string" ? payload : JSON.stringify(payload ?? "");
                if (msg.includes("already exists")) {
                  // 同 label webview 已存在（历史并发创建兜底）：Tauri 侧实例可用，忽略。
                  return;
                }
                diagLog(`[webview] error tab=${tab.id} msg=${msg}`);
                useBrowserStore.getState().updateTab(tab.id, { isLoading: false, title: "Load failed" });
              })
              .then((fn) => {
                if (typeof fn === "function") unlistens.push(fn);
              });
          }
          await page.attach(wv);
          for (const eventName of events) {
            const unlisten = await wvAny.listen(eventName, () => {
              const isLoading = eventName.includes("start");
              useBrowserStore.getState().updateTab(tab.id, { isLoading });
              if (eventName === "tauri://navigation-finished") {
                void installNewTabBridge(tab.id);
                void syncTabStateFromWebview(tab.id, wv, false);
                if (tab.id === activeTabId) scheduleSyncBurst(500);
              }
              if (isLoading) {
                // 收紧桥注入窗口期：页面加载 1.5s 后提前注入（幂等，__avaNewTabBridgeInstalled 守卫），
                // 8s 兜底保留；窗口期内点击 target=_blank 链接会被 WebView2 静默吞掉。
                window.setTimeout(() => {
                  void installNewTabBridge(tab.id);
                }, 1500);
                window.setTimeout(() => {
                  const currentTab = useBrowserStore.getState().tabs.find((t) => t.id === tab.id);
                  if (currentTab?.isLoading) {
                    void installNewTabBridge(tab.id);
                    void syncTabStateFromWebview(tab.id, wv, false);
                  }
                }, 8000);
              }
            });
            if (typeof unlisten === "function") unlistens.push(unlisten);
          }
          wvAny.__ava_unlistens = unlistens;
          window.setTimeout(() => {
            void installNewTabBridge(tab.id);
            void syncTabStateFromWebview(tab.id, wv, false);
            if (tab.id === activeTabId) scheduleSyncBurst(800);
          }, 1800);
        } finally {
          creatingRef.current.delete(tab.id);
        }
      }

      // 2. 关闭已移除的 Webview
      const currentTabIds = new Set(tabs.map((t) => t.id));
      for (const [tabId, wv] of webviewsRef.current.entries()) {
        if (!currentTabIds.has(tabId)) {
          const wvAny = wv as unknown as { __ava_unlistens?: Array<() => void>; close: () => Promise<void> };
          const unlistens = wvAny.__ava_unlistens;
          if (Array.isArray(unlistens)) unlistens.forEach((fn) => fn());
          wvAny.close().catch(() => {});
          unregisterBrowserPage(tabId);
          webviewsRef.current.delete(tabId);
        }
      }

      // 3. 更新活跃 Webview 引用
      activeWebviewRef.current = activeTabId ? webviewsRef.current.get(activeTabId) || null : null;
      lastRectRef.current = null;
      scheduleSyncBurst(1200);
    };

    void updateWebviews();
    return () => {
      isDestroyed = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tabs.map((t) => t.id).join(","), activeTabId]);

  // 活跃标签页可见性
  useEffect(() => {
    activeWebviewRef.current = activeTabId ? webviewsRef.current.get(activeTabId) || null : null;
    lastRectRef.current = null;
    for (const [tabId, wv] of webviewsRef.current.entries()) {
      if (tabId !== activeTabId && visibilityRef.current.get(tabId) !== false) {
        wv.hide().catch(() => {});
        wv.setPosition(new LogicalPosition(-10000, -10000)).catch(() => {});
        visibilityRef.current.set(tabId, false);
      }
    }
    scheduleSyncBurst(800);
    const observer = new ResizeObserver(() => scheduleSyncBurst(350));
    if (containerRef.current) observer.observe(containerRef.current);
    return () => observer.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeTabId, layoutKey]);

  return (
    <div className="flex flex-col h-full relative overflow-hidden bg-[var(--bg-primary)]">
      <BrowserToolbar tab={activeTab} />
      <div className="flex-1 relative bg-white overflow-hidden">
        {activeTab ? (
          <BrowserTab tab={activeTab} containerRef={containerRef} />
        ) : (
          <div className="w-full h-full flex items-center justify-center text-[var(--text-muted)]">
            请打开或选择一个标签页
          </div>
        )}
      </div>
    </div>
  );
}
