// 隐藏一次性 webview 页面管理器：承接 WebSearch 等 `websearch-` 前缀 tab_id 的
// 浏览器命令，在离屏的独立 webview 中执行，不进 tab 栏与 Canvas，用后即毁。
//
// 与可见 tab 链路（BrowserView → browserStore → Canvas artifact）完全隔离：
// - label 沿用 `browser-webview-{tab_id}`，自动命中既有 ACL（browser-webviews.json
//   的 `browser-webview-*` remote capability）与 `browser_eval` / `browser_navigate`；
// - 创建方式对齐 BrowserView 可见 tab：**直接以目标 URL 创建**（首个 goto 短路），
//   避免 about:blank → 远程页面的二次文档切换（eval 落在中间文档会被丢弃，
//   历史上正是「注入成功但零回传」故障的成因之一）；
// - 不可见性仅靠离屏坐标（子 webview 渲染被窗口裁剪），不调用 hide()——
//   IsVisible=false 与首次加载竞速同样会触发远程页面 IPC 静默失效；
// - 复用 BrowserPage 执行命令（结果经 `browser-command-finished` 事件回填），
//   仅拦截 close_tab（其默认实现会写 browserStore）；
// - 由 server 端 CloseTab 或本地兜底清理（TTL / 容量上限）销毁，防泄漏。

import { invoke } from "@tauri-apps/api/core";
import { Webview } from "@tauri-apps/api/webview";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { LogicalPosition } from "@tauri-apps/api/window";

import { browserApi } from "../api/browser";
import { BrowserPage, diagLog } from "./browserPage";
import type { BrowserDispatch } from "../types/browser";

/** 隐藏页面并发上限：超出销毁最旧（WebSearch 并行度通常 ≤4）。 */
const MAX_HIDDEN_PAGES = 4;
/** 隐藏页面存活上限：server 异常未发 CloseTab 时的兜底回收。 */
const PAGE_TTL_MS = 5 * 60 * 1000;
/** 等待 webview 在 Tauri 侧创建完成的超时。 */
const CREATE_WAIT_MS = 8000;

interface HiddenPageEntry {
  page: BrowserPage;
  createdAt: number;
  /** 创建 webview 时使用的初始 URL（首个 goto 据此短路，导航已在创建时完成）。 */
  initialUrl: string | null;
  /** 本次是否新创建（false = getByLabel 复用既有实例，goto 需照常导航）。 */
  fresh: boolean;
}

/** tab_id（`websearch-<uuid>`）→ 隐藏页面。 */
const hiddenPages = new Map<string, HiddenPageEntry>();

/** 执行一条隐藏页面命令并回传结果（入口，由 browserCommandHandler 路由）。 */
export function runHiddenDispatch(dispatch: BrowserDispatch): void {
  void executeHidden(dispatch);
}

async function executeHidden(dispatch: BrowserDispatch): Promise<void> {
  const report = (ok: boolean, error?: string, data?: unknown) =>
    browserApi.reportResult({ request_id: dispatch.request_id, ok, error, data }).catch(() => {});
  sweep();
  try {
    // close_tab 拦截：直接销毁隐藏 webview（BrowserPage.closeTab 会写 browserStore）。
    if (dispatch.cmd.type === "close_tab") {
      destroyPage(dispatch.tab_id);
      await report(true);
      return;
    }
    // 新建页面时以首个 goto 的目标 URL 直接创建 webview，短路该 goto。
    const gotoUrl = dispatch.cmd.type === "goto" ? dispatch.cmd.url : null;
    const { page, fresh, initialUrl } = await ensurePage(dispatch.tab_id, gotoUrl);
    if (fresh && gotoUrl !== null && gotoUrl === initialUrl) {
      await report(true, undefined, null);
      return;
    }
    const result = await page.execute(dispatch.cmd);
    if (!result.ok) void logFailure(dispatch, page, result.error ?? "");
    await report(result.ok, result.error ?? undefined, result.data);
  } catch (e) {
    const msg = String(e instanceof Error ? e.message : e);
    diagLog(`[hiddenPages] dispatch error tab=${dispatch.tab_id} cmd=${dispatch.cmd.type} err=${msg}`);
    await report(false, msg);
  }
}

/** 命令失败时经 [fe] 诊断日志记录 webview 实际 URL（零回传故障的关键现场）。 */
async function logFailure(dispatch: BrowserDispatch, page: BrowserPage, err: string): Promise<void> {
  let url = "<not-attached>";
  if (page.webview) {
    // browser_get_url 在 Rust 侧直读 webview URL，不依赖页面 IPC 通道。
    url = await invoke<string>("browser_get_url", { tabId: dispatch.tab_id }).catch(() => "<url() failed>");
  }
  diagLog(`[hiddenPages] dispatch failed tab=${dispatch.tab_id} cmd=${dispatch.cmd.type} err=${err} url=${url}`);
}

/** 取（或创建）tab_id 对应的隐藏页面，等待其 webview 在 Tauri 侧创建完成。 */
async function ensurePage(
  tabId: string,
  gotoUrl: string | null,
): Promise<{ page: BrowserPage; fresh: boolean; initialUrl: string | null }> {
  const existing = hiddenPages.get(tabId);
  if (existing) {
    return { page: await waitForReady(existing.page), fresh: false, initialUrl: existing.initialUrl };
  }

  const page = new BrowserPage(tabId);
  const entry: HiddenPageEntry = { page, createdAt: Date.now(), initialUrl: gotoUrl, fresh: true };
  hiddenPages.set(tabId, entry);

  const label = `browser-webview-${tabId}`;
  let webview = await Webview.getByLabel(label);
  if (webview) {
    // 复用已存在实例（极端竞态兜底）：无需等 created 事件；goto 不短路、照常导航。
    page.markReady();
    entry.fresh = false;
  } else {
    // 离屏创建：直接以目标 URL 作为初始文档（对齐 BrowserView 可见 tab 的创建方式）。
    // 不调用 hide()——子 webview 位于窗口客户区之外，渲染被裁剪天然不可见，
    // 且规避 IsVisible=false 与首次加载竞速导致的远程页面 IPC 静默失效。
    webview = new Webview(getCurrentWebviewWindow(), label, {
      url: gotoUrl ?? "about:blank",
      x: -10000,
      y: -10000,
      width: 1280,
      height: 800,
    });
    webview
      .once("tauri://created", () => {
        page.markReady();
        diagLog(`[hiddenPages] created tab=${tabId} url=${gotoUrl ?? "about:blank"}`);
        webview?.setPosition(new LogicalPosition(-10000, -10000)).catch(() => {});
      })
      .catch(() => {});
    webview
      .once("tauri://error", (event?: unknown) => {
        const payload = (event as { payload?: unknown } | undefined)?.payload;
        const msg = typeof payload === "string" ? payload : JSON.stringify(payload ?? "");
        if (msg.includes("already exists")) return;
        diagLog(`[hiddenPages] create error tab=${tabId} msg=${msg}`);
        destroyPage(tabId);
      })
      .catch(() => {});
  }
  await page.attach(webview);
  const p = await (async () => {
    try {
      return await waitForReady(page);
    } catch (e) {
      destroyPage(tabId); // created 未触发（webview 卡死）：销毁半成品，防僵尸复用
      throw e;
    }
  })();
  return { page: p, fresh: entry.fresh, initialUrl: entry.initialUrl };
}

/** 轮询 page.ready（`tauri://created` 触发 markReady），超时抛错由上报路径兜底。 */
function waitForReady(page: BrowserPage, timeoutMs = CREATE_WAIT_MS): Promise<BrowserPage> {
  return new Promise((resolve, reject) => {
    const start = Date.now();
    const tick = () => {
      if (page.ready && page.webview) {
        resolve(page);
        return;
      }
      if (Date.now() - start > timeoutMs) {
        reject(new Error(`hidden page not ready: ${page.tabId}`));
        return;
      }
      setTimeout(tick, 50);
    };
    tick();
  });
}

/** 兜底清理：回收超 TTL 页面；超出并发上限销毁最旧。每次 dispatch 时触发。 */
function sweep(): void {
  const now = Date.now();
  for (const [tabId, entry] of hiddenPages) {
    if (now - entry.createdAt > PAGE_TTL_MS) destroyPage(tabId);
  }
  while (hiddenPages.size > MAX_HIDDEN_PAGES) {
    const oldest = [...hiddenPages.entries()].sort((a, b) => a[1].createdAt - b[1].createdAt)[0];
    if (!oldest) break;
    destroyPage(oldest[0]);
  }
}

/** 销毁隐藏页面：清理注册表与未决命令，关闭 webview（幂等）。 */
function destroyPage(tabId: string): void {
  const entry = hiddenPages.get(tabId);
  if (!entry) return;
  hiddenPages.delete(tabId);
  // 先取 webview 引用：dispose() 会把 page.webview 置 null。
  const wv = entry.page.webview as unknown as { close?: () => Promise<void> } | null;
  entry.page.dispose();
  wv?.close?.().catch(() => {});
}
