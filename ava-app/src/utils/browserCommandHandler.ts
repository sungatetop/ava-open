// 内置浏览器命令处理中枢：承接 WS `browser_cmd_request`，按 tab_id 分流——
// `websearch-` 前缀交给 hiddenPages 的独立隐藏 webview 执行；其余交给对应 tab 的
// BrowserPage 执行（缺失时自动建可见 tab + Canvas artifact）。结果均经 HTTP
// /v1/browser/result 回传后端回填 oneshot。由 chatStore 的 connectEvents 转发到此处。

import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { getBrowserPage, type BrowserPage } from "./browserPage";
import { runHiddenDispatch } from "./hiddenPages";
import { browserApi } from "../api/browser";
import { useBrowserStore } from "../store/browserStore";
import { useCanvasStore } from "../store/canvasStore";
import type { BrowserDispatch } from "../types/browser";

/** WebSearch 一次性搜索页 tab_id 前缀：路由到独立隐藏 webview（不建可见 tab）。 */
const HIDDEN_SEARCH_TAB_PREFIX = "websearch-";

/** 主窗口标签：内置浏览器（可见 tab 与隐藏搜索页）只在主窗口内创建。 */
const MAIN_WINDOW_LABEL = "main";

/** 悬浮窗 → 主窗口的浏览器命令转发事件（butler 无浏览器能力，统一委托主窗口执行）。 */
export const BROWSER_DISPATCH_FORWARD = "browser:dispatch-forward";

type CmdHandler = (dispatch: BrowserDispatch) => void;

let handler: CmdHandler | null = null;

/** 近期已处理的 request_id（会话 WS 与全局 WS 竞态双投递时去重，超容量丢弃最旧）。 */
const seenRequestIds = new Set<string>();
const SEEN_MAX = 128;

/** 首次见到返回 true 并登记；重复出现返回 false。 */
function markSeen(requestId: string): boolean {
  if (seenRequestIds.has(requestId)) return false;
  seenRequestIds.add(requestId);
  if (seenRequestIds.size > SEEN_MAX) {
    const oldest = seenRequestIds.values().next().value;
    if (oldest !== undefined) seenRequestIds.delete(oldest);
  }
  return true;
}

/** 注册命令处理器（useBrowserCommands 挂载时调用）。 */
export function setBrowserCmdHandler(h: CmdHandler | null): void {
  handler = h;
}

/** 从命令中提取目标 URL（goto 命令携带）。 */
function urlFromDispatch(dispatch: BrowserDispatch): string | null {
  if (dispatch.cmd.type === "goto" && typeof dispatch.cmd.url === "string") {
    return dispatch.cmd.url;
  }
  return null;
}

/** 从 URL 提取 hostname 作为 artifact 标题（解析失败回退通用名）。 */
function hostFromUrl(url: string | null): string {
  if (!url) return "网页";
  try {
    return new URL(url).hostname || "网页";
  } catch {
    return "网页";
  }
}

/** 等待浏览器命令处理器就绪（Canvas 浏览器 artifact 挂载），最多约 3 秒。 */
function waitForHandler(timeoutMs = 3000): Promise<boolean> {
  return new Promise((resolve) => {
    const start = Date.now();
    const tick = () => {
      if (handler) {
        resolve(true);
        return;
      }
      if (Date.now() - start > timeoutMs) {
        resolve(false);
        return;
      }
      setTimeout(tick, 50);
    };
    tick();
  });
}

/** 等待目标 tab 的 BrowserPage 就绪（webview 在 Tauri 侧创建完成），最多约 5 秒。 */
function waitForPage(tabId: string, timeoutMs = 5000): Promise<BrowserPage | null> {
  return new Promise((resolve) => {
    const start = Date.now();
    const tick = () => {
      const page = getBrowserPage(tabId);
      // 需 webview 已 attach 且 Tauri 侧已创建（label 已注册），否则 navigate/eval 会报 webview not found。
      if (page && page.webview && page.ready) {
        resolve(page);
        return;
      }
      if (Date.now() - start > timeoutMs) {
        resolve(null);
        return;
      }
      setTimeout(tick, 50);
    };
    tick();
  });
}

/** 等 handler 与 tab 的 BrowserPage 均就绪后执行命令并回传，避免 "tab not found"。 */
async function executeWithReady(dispatch: BrowserDispatch, report: (ok: boolean, error?: string, data?: unknown) => void): Promise<void> {
  const ready = await waitForHandler();
  if (!ready) {
    await report(false, "browser view not mounted");
    return;
  }
  const page = await waitForPage(dispatch.tab_id);
  if (!page) {
    await report(false, "tab not found");
    return;
  }
  const result = await page.execute(dispatch.cmd);
  await report(result.ok, result.error ?? undefined, result.data);
}

/** 当前是否主窗口（非 Tauri 环境按主窗口处理，后者已被更早的环境检查拦下）。 */
function isMainWindow(): boolean {
  try {
    return getCurrentWebviewWindow().label === MAIN_WINDOW_LABEL;
  } catch {
    return true;
  }
}

/**
 * 把浏览器命令转发给主窗口执行。
 *
 * 内置浏览器的可见 tab 与 WebSearch 隐藏搜索页都以**当前窗口**为父创建子
 * webview，而 Tauri capability 只给主窗口授了 `browser_eval` 等命令；悬浮窗
 * （label=butler）在自己窗口里执行会报
 * `browser_eval not allowed on window "butler"`。故非主窗口一律委托。
 */
async function forwardToMain(dispatch: BrowserDispatch): Promise<void> {
  try {
    const { emitTo } = await import("@tauri-apps/api/event");
    await emitTo(MAIN_WINDOW_LABEL, BROWSER_DISPATCH_FORWARD, dispatch);
  } catch (err) {
    console.debug("[browser] 命令转发主窗口失败:", err);
  }
}

/** 主窗口注册转发监听：把其它窗口转来的浏览器命令就地执行（返回取消函数）。
 *  非 Tauri 环境（纯浏览器访问）无 IPC，register 直接返回空取消函数，
 *  避免 listen 抛 transformCallback TypeError 形成未捕获 rejection（UX 报告 P1-3）。 */
export function registerBrowserDispatchForwarding(): Promise<() => void> {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
    return Promise.resolve(() => {});
  }
  return import("@tauri-apps/api/event").then(({ listen }) =>
    listen<BrowserDispatch>(BROWSER_DISPATCH_FORWARD, (event) => {
      handleBrowserCmdRequest(event.payload);
    }),
  );
}

/** chatStore 转发的入口。 */
export function handleBrowserCmdRequest(dispatch: BrowserDispatch): void {
  // 内置浏览器命令只有 Tauri 桌面环境能执行（webview 依赖 Tauri IPC）。
  // ava-server 会向所有连接的前端广播命令（含浏览器模式窗口）：普通浏览器窗口
  // 执行必然失败（new Webview invoke 报错 → "Load failed"），且抢先回填失败结果
  // 会污染 Tauri 窗口的成功回填（oneshot 先到先得）。故非 Tauri 环境直接忽略。
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
    return;
  }
  // 会话 WS 与全局 WS 可能竞态双投递同一命令：按 request_id 去重，重复直接忽略。
  if (!markSeen(dispatch.request_id)) {
    return;
  }
  // 非主窗口（悬浮窗）收到的命令委托主窗口执行：浏览器 webview 与其 IPC 权限
  // 都在主窗口侧，本地执行会因 capability 缺权限而失败。
  if (!isMainWindow()) {
    void forwardToMain(dispatch);
    return;
  }
  // WebSearch 一次性搜索页：路由到独立隐藏 webview（不进 tab 栏/Canvas），
  // 无论浏览器视图是否挂载均可用。
  if (dispatch.tab_id.startsWith(HIDDEN_SEARCH_TAB_PREFIX)) {
    runHiddenDispatch(dispatch);
    return;
  }
  if (handler) {
    handler(dispatch);
    return;
  }
  void autoMountAndExecute(dispatch);
}

/**
 * Canvas 内置浏览器未挂载时：自动在 Canvas 中创建浏览器 artifact + 目标 tab（若缺失），
 * 打开 Canvas，等浏览器视图挂载（handler 就绪）后执行命令并回传结果。
 * 解决 "browser view not mounted"。浏览器只存在于 Canvas 中，不切独立页面。
 */
async function autoMountAndExecute(dispatch: BrowserDispatch): Promise<void> {
  const report = (ok: boolean, error?: string, data?: unknown) =>
    browserApi.reportResult({ request_id: dispatch.request_id, ok, error, data }).catch(() => {});

  // 1. 若目标 tab 不存在，用 goto 的 URL 创建（tab_id 对齐后端，如 "default"）。
  const { tabs, addTab } = useBrowserStore.getState();
  if (!tabs.some((t) => t.id === dispatch.tab_id)) {
    const url = urlFromDispatch(dispatch) ?? "https://www.bing.com";
    addTab(url, dispatch.tab_id);
  }

  // 2. 在 Canvas 中创建/激活浏览器 artifact（与 openToolTab("browser") 一致：artifact 与 tab 同 id）。
  const canvasState = useCanvasStore.getState();
  if (!canvasState.artifacts.some((a) => a.id === dispatch.tab_id)) {
    canvasState.setArtifact({
      id: dispatch.tab_id,
      title: hostFromUrl(urlFromDispatch(dispatch)),
      type: "browser",
      content: "",
    });
  } else {
    canvasState.switchArtifact(dispatch.tab_id);
  }

  // 3. 等 handler 与 BrowserPage 就绪后执行命令。
  await executeWithReady(dispatch, report);
}

/** 执行命令并回传结果的默认处理器。 */
export async function executeBrowserDispatch(dispatch: BrowserDispatch): Promise<void> {
  const report = (ok: boolean, error?: string, data?: unknown) =>
    browserApi.reportResult({ request_id: dispatch.request_id, ok, error, data }).catch(() => {});
  // 命令可能早于 BrowserPage 注册到达（如 WebSearch 的 Goto 后紧跟 WaitForFunction/Content），
  // 等待 page 就绪后再执行，避免 "tab not found"。
  await executeWithReady(dispatch, report);
}
