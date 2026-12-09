// 内置浏览器执行层。
// webview 直接持有于 ava-app；本模块提供 JS 注入库（JS_HELPERS）、eval_js 桥接
// 与 execute 命令分发。执行结果经 Tauri `browser_command_result` → `browser-command-finished`
// 事件在 ava-app 进程内闭环回填。

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Webview } from "@tauri-apps/api/webview";
import { useBrowserStore } from "../store/browserStore";
import type { BrowserCommand, BrowserResult } from "../types/browser";

/** 默认动作超时（毫秒），对齐后端 default_timeout()。 */
const DEFAULT_TIMEOUT_MS = 5000;

/** 前端诊断日志：追加到 browser-cmd.log（经 browser_log 命令，失败静默）。 */
export function diagLog(line: string): void {
  const t = new Date().toISOString().slice(11, 23);
  void invoke("browser_log", { line: `[fe ${t}] ${line}` }).catch(() => {});
}

/** 注入到 webview 的 Playwright 风格语义选择器与快照工具。 */
export const JS_HELPERS = `
    window.__pw_get_by_testid = function(id) {
        return Array.from(document.querySelectorAll('[data-testid="'+id+'"],[data-test-id="'+id+'"],[test-id="'+id+'"]'));
    };
    window.__pw_get_by_text = function(text, exact = false) {
        const results = [];
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, null, false);
        let node;
        while(node = walker.nextNode()) {
            const t = node.textContent.trim();
            if (exact ? t === text : t.includes(text)) {
                if (node.parentElement) results.push(node.parentElement);
            }
        }
        return results;
    };
    window.__pw_get_by_label = function(text, exact = false) {
        const results = [];
        const labels = Array.from(document.querySelectorAll('label'));
        for (const label of labels) {
            const t = label.textContent.trim();
            if (exact ? t === text : t.includes(text)) {
                const forId = label.getAttribute('for');
                if (forId) { const el = document.getElementById(forId); if (el) results.push(el); }
                else { const el = label.querySelector('input,textarea,select'); if (el) results.push(el); }
            }
        }
        const ariaLabels = document.querySelectorAll('[aria-label'+ (exact ? '="'+text+'"' : '*="'+text+'"') + ']');
        results.push(...Array.from(ariaLabels));
        return results;
    };
    window.__pw_get_by_placeholder = function(text, exact = false) {
        return Array.from(document.querySelectorAll('[placeholder'+ (exact ? '="'+text+'"' : '*="'+text+'"') + ']'));
    };
    window.__pw_get_by_alt = function(text, exact = false) {
        return Array.from(document.querySelectorAll('[alt'+ (exact ? '="'+text+'"' : '*="'+text+'"') + ']'));
    };
    window.__pw_get_by_title = function(text, exact = false) {
        return Array.from(document.querySelectorAll('[title'+ (exact ? '="'+text+'"' : '*="'+text+'"') + ']'));
    };
    window.__pw_get_by_role = function(role, name = null) {
        const implicitRoles = {
            'link': 'a', 'button': 'button',
            'textbox': 'input[type="text"],input:not([type]),textarea',
            'checkbox': 'input[type="checkbox"]', 'radio': 'input[type="radio"]',
            'combobox': 'select', 'heading': 'h1,h2,h3,h4,h5,h6', 'img': 'img,svg'
        };
        const selector = implicitRoles[role] ? (implicitRoles[role] + ',[role="'+role+'"]') : '[role="'+role+'"]';
        return Array.from(document.querySelectorAll(selector)).filter(el => {
            if (!name) return true;
            const t = (el.textContent || el.getAttribute('aria-label') || el.getAttribute('title') || el.placeholder || '').toLowerCase();
            return t.includes(name.toLowerCase());
        });
    };
    window.__ava_get_snapshot = function() {
        window.__ava_ref_map = new Map();
        let refCounter = 1;
        function getRole(el) {
            const role = el.getAttribute('role');
            if (role) return role;
            const tag = el.tagName.toLowerCase();
            const implicitRoles = {
                'a': 'link', 'button': 'button',
                'input': el.type === 'checkbox' ? 'checkbox' : (el.type === 'radio' ? 'radio' : 'textbox'),
                'textarea': 'textbox', 'select': 'combobox',
                'h1': 'heading', 'h2': 'heading', 'h3': 'heading', 'h4': 'heading', 'h5': 'heading', 'h6': 'heading',
                'img': 'img', 'nav': 'navigation', 'header': 'banner', 'footer': 'contentinfo',
                'ul': 'list', 'ol': 'list', 'li': 'listitem', 'p': 'paragraph', 'hr': 'separator',
                'main': 'main', 'article': 'article', 'section': 'section', 'aside': 'complementary',
                'form': 'form', 'label': 'label'
            };
            return implicitRoles[tag] || 'generic';
        }
        function buildTree(el, depth = 0) {
            if (depth > 15) return null;
            const rect = el.getBoundingClientRect();
            if (rect.width <= 0 || rect.height <= 0 || rect.bottom < -500 || rect.top > window.innerHeight + 500) return null;
            const style = window.getComputedStyle(el);
            if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return null;
            const tag = el.tagName.toLowerCase();
            const role = getRole(el);
            const ref = 'e' + (refCounter++);
            window.__ava_ref_map.set(ref, el);
            const attributes = [];
            if (document.activeElement === el) attributes.push('active');
            if (tag.startsWith('h')) { const level = tag.substring(1); if (!isNaN(level)) attributes.push('level=' + level); }
            if (el.hasAttribute('aria-expanded')) attributes.push(el.getAttribute('aria-expanded') === 'true' ? 'expanded' : 'collapsed');
            if (style.cursor === 'pointer') attributes.push('cursor=pointer');
            attributes.push('ref=' + ref);
            let textContent = "";
            for (let node of el.childNodes) {
                if (node.nodeType === 3) { const t = node.textContent.trim(); if (t) textContent += t + " "; }
            }
            textContent = textContent.trim();
            if (tag === 'img') textContent = el.alt || el.title || textContent;
            if (tag === 'input' || tag === 'textarea') textContent = el.value || textContent;
            let line = '  '.repeat(depth) + '- ' + role;
            if (textContent) line += ' "' + textContent.replace(/\\n/g, ' ').substring(0, 100).replace(/"/g, '\\\\"') + '"';
            if (attributes.length > 0) line += ' [' + attributes.join('] [') + ']';
            const children = [];
            if (tag === 'a' && el.hasAttribute('href')) children.push('  '.repeat(depth + 1) + '- /url: ' + el.getAttribute('href'));
            if ((tag === 'input' || tag === 'textarea') && el.placeholder) children.push('  '.repeat(depth + 1) + '- /placeholder: ' + el.placeholder);
            for (let child of el.children) { const childTree = buildTree(child, depth + 1); if (childTree) children.push(childTree); }
            if (role === 'generic' && !textContent && children.length === 0) return null;
            if (children.length > 0) return line + ':\\n' + children.join('\\n');
            return line;
        }
        return buildTree(document.body);
    };
    window.__pw_resolve_selector = function(selector) {
        if (!selector) return [];
        let els = [document];
        const parts = selector.split(' >> ');
        const stripQuotes = (s) => {
            s = s.trim();
            if ((s.startsWith("'") && s.endsWith("'")) || (s.startsWith('"') && s.endsWith('"'))) return s.slice(1, -1);
            return s;
        };
        for (const part of parts) {
            const p = part.trim();
            if (p.startsWith('nth=')) { const n = parseInt(p.slice(4)); els = [els[n]]; if (els[0] === undefined) return []; continue; }
            if (p === 'first') { els = [els[0]]; if (els[0] === undefined) return []; continue; }
            if (p === 'last') { els = [els[els.length - 1]]; if (els[0] === undefined) return []; continue; }
            let nextEls = [];
            for (const root of els) {
                let found = [];
                if (/^e\\d+$/.test(p)) { const refEl = window.__ava_ref_map && window.__ava_ref_map.get(p); if (refEl) found = [refEl]; }
                else if (p.startsWith('text=')) found = window.__pw_get_by_text(stripQuotes(p.slice(5)));
                else if (p.startsWith('label=')) found = window.__pw_get_by_label(stripQuotes(p.slice(6)));
                else if (p.startsWith('placeholder=')) found = window.__pw_get_by_placeholder(stripQuotes(p.slice(12)));
                else if (p.startsWith('alt=')) found = window.__pw_get_by_alt(stripQuotes(p.slice(4)));
                else if (p.startsWith('title=')) found = window.__pw_get_by_title(stripQuotes(p.slice(6)));
                else if (p.startsWith('testid=')) found = window.__pw_get_by_testid(stripQuotes(p.slice(7)));
                else if (p.startsWith('role=')) {
                    const rolePart = p.slice(5);
                    const match = rolePart.match(/([^\\[]+)(?:\\[name="([^"]+)"\\])?/);
                    if (match) { const role = stripQuotes(match[1]); const name = match[2] ? stripQuotes(match[2]) : null; found = window.__pw_get_by_role(role, name); }
                }
                else { found = Array.from((root === document ? document : root).querySelectorAll(p)); }
                nextEls.push(...found);
            }
            els = nextEls;
            if (els.length === 0) break;
        }
        return els.filter(el => el && el.nodeType === 1);
    };
`;

/** 将字符串序列化为 JS 字符串字面量（含双引号）。 */
function jsonStr(s: string): string {
  return JSON.stringify(s) ?? `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

/** 生成等待元素可见后执行动作的 JS 脚本（含 actionability 检查）。 */
function actionJs(selector: string, timeoutMs: number, actionBody: string): string {
  const sel = jsonStr(selector);
  const disp = jsonStr(selector);
  return `(async function(){
    var dl=Date.now()+${timeoutMs};
    console.log('[BrowserPage] Waiting for element: ' + ${disp});
    while(Date.now()<dl){
      var els=window.__pw_resolve_selector(${sel});
      var el=els[0];
      if(el){
        if (!el.isConnected) { throw new Error('element detached from DOM (ref may be stale, call get_snapshot to refresh): ' + ${disp}); }
        var r=el.getBoundingClientRect();
        var st=getComputedStyle(el);
        if (r.width === 0 || r.height === 0) {
          el.scrollIntoView({block:'center', inline:'center'});
          await new Promise(r => setTimeout(r, 100));
          r = el.getBoundingClientRect();
          st = getComputedStyle(el);
        }
        var isVisible = (function() {
          if (st.display === 'none' || st.visibility === 'hidden' || st.opacity === '0') return false;
          if (r.width <= 0 || r.height <= 0) return false;
          if (st.pointerEvents === 'none') return false;
          if (el.disabled === true || el.getAttribute('aria-disabled') === 'true') return false;
          var cx = r.left + r.width / 2;
          var cy = r.top + r.height / 2;
          var topEl = document.elementFromPoint(cx, cy);
          if (topEl && topEl !== el && !el.contains(topEl) && !topEl.contains(el)) return false;
          return true;
        })();
        if(isVisible){
          console.log('[BrowserPage] Element found and visible: ' + ${disp});
          ${actionBody};
          return null;
        }
      }
      await new Promise(function(r){setTimeout(r,200)});
    }
    var elsFinal = window.__pw_resolve_selector(${sel});
    var elFinal = elsFinal[0];
    var status = 'not found';
    if (elFinal) {
      if (!elFinal.isConnected) { status = 'detached from DOM'; }
      else {
        var r=elFinal.getBoundingClientRect();
        var st=getComputedStyle(elFinal);
        status = 'found but invisible (width:'+r.width+', height:'+r.height+', vis:'+st.visibility+', display:'+st.display+', opacity:'+st.opacity+')';
      }
    }
    console.error('[BrowserPage] Timeout waiting for element: ' + ${disp} + ' (' + status + ')');
    throw new Error('timeout ('+${timeoutMs}+'ms) waiting for '+${disp} + ' (' + status + ')');
  })()`;
}

/** 生成等待元素出现后执行查询表达式并返回结果的 JS 脚本。 */
function queryJs(selector: string, timeoutMs: number, returnExpr: string): string {
  const sel = jsonStr(selector);
  const disp = jsonStr(selector);
  return `(async function(){
    var dl=Date.now()+${timeoutMs};
    console.log('[BrowserPage] Querying element: ' + ${disp});
    while(Date.now()<dl){
      var els=window.__pw_resolve_selector(${sel});
      var el=els[0];
      if(el){
        console.log('[BrowserPage] Element found for query: ' + ${disp});
        return ${returnExpr};
      }
      await new Promise(function(r){setTimeout(r,200)});
    }
    var elsFinal = window.__pw_resolve_selector(${sel});
    var elFinal = elsFinal[0];
    var status = elFinal ? 'found but query failed' : 'not found';
    console.error('[BrowserPage] Timeout querying element: ' + ${disp} + ' (' + status + ')');
    throw new Error('timeout ('+${timeoutMs}+'ms) waiting for '+${disp} + ' (' + status + ')');
  })()`;
}

interface PendingCommand {
  resolve: (r: BrowserResult) => void;
  reject: (e: string) => void;
  timer: number;
}

let pageCounter = 0;

/** 全局 BrowserPage 注册表：tabId → BrowserPage，供命令接收钩子查找页面。 */
const pageRegistry = new Map<string, BrowserPage>();

export function getBrowserPage(tabId: string): BrowserPage | null {
  return pageRegistry.get(tabId) ?? null;
}

export function registerBrowserPage(page: BrowserPage): void {
  pageRegistry.set(page.tabId, page);
}

export function unregisterBrowserPage(tabId: string): void {
  const page = pageRegistry.get(tabId);
  if (page) {
    page.dispose();
    pageRegistry.delete(tabId);
  }
}

/** 按 label 销毁 tab 对应的原生 webview（幂等：webview 不存在时静默完成）。
 * 供 BrowserView 未挂载的场景回收残留 webview（如 tab 关闭发生在视图卸载之后）。 */
export async function destroyTabWebview(tabId: string): Promise<void> {
  const wv = await Webview.getByLabel(`browser-webview-${tabId}`).catch(() => null);
  if (wv) await wv.close().catch(() => {});
}

/**
 * 内置浏览器单页面的前端句柄：持有 webview，执行命令并通过
 * `browser-command-finished` 事件回填结果。
 */
export class BrowserPage {
  readonly tabId: string;
  webview: Webview | null = null;
  /** Tauri 侧 webview 是否已真正创建（label 已注册，可执行 navigate/eval）。 */
  ready = false;
  private pending = new Map<string, PendingCommand>();
  private unlisten: UnlistenFn | null = null;

  constructor(tabId: string) {
    this.tabId = tabId;
  }

  /** 标记 webview 已在 Tauri 侧创建完成（`tauri://created` 事件触发时调用）。 */
  markReady(): void {
    this.ready = true;
  }

  /** 绑定 webview 并注册结果监听（浏览器视图创建后调用）。 */
  async attach(webview: Webview): Promise<void> {
    this.webview = webview;
    if (this.unlisten) return;
    this.unlisten = await listen<{ id: string; ok: boolean; data?: unknown; error?: string | null }>(
      "browser-command-finished",
      (event) => {
        const { id, ok, data, error } = event.payload;
        const p = this.pending.get(id);
        if (!p) return;
        this.pending.delete(id);
        window.clearTimeout(p.timer);
        if (ok) p.resolve({ ok: true, data, error: null });
        else p.resolve({ ok: false, data: undefined, error: error ?? "执行失败" });
      }
    );
  }

  /** 卸载时清理监听与未决命令。 */
  dispose(): void {
    if (this.unlisten) {
      this.unlisten();
      this.unlisten = null;
    }
    for (const [, p] of this.pending) {
      window.clearTimeout(p.timer);
      p.reject("page disposed");
    }
    this.pending.clear();
    this.webview = null;
    this.ready = false;
  }

  /** 在 webview 中执行 JS 脚本，经 `browser-command-finished` 事件接收结果。 */
  async evalJs(script: string): Promise<BrowserResult> {
    const wv = this.webview;
    if (!wv) {
      return { ok: false, data: undefined, error: "webview not attached" };
    }

    const id = `bp${pageCounter++}`;
    const result = new Promise<BrowserResult>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        this.pending.delete(id);
        reject("Command timeout (30s)");
      }, 30_000);
      this.pending.set(id, { resolve, reject, timer });
    });

    const wrapped = `(async () => {
      if (!window.__pw_resolve_selector) {
        ${JS_HELPERS}
      }
      const __pw_id = ${jsonStr(id)};
      // 诊断：把远程页面内环境与 invoke 回传状态记录在页内变量 window.__ava_diag，
      // 需要查看时经 evalJs("window.__ava_diag") 读回。
      // 注意：禁止写入 location.hash —— 会篡改页面 URL（fragment 在刷新后保留，
      // 且 href 自引用导致每轮嵌套一层 encode，指数膨胀）并污染浏览历史。
      const __pw_diag = (state, msg) => {
        try {
          window.__ava_diag = {
            id: __pw_id, state: String(state), msg: String(msg || '').slice(0, 400),
            internals: typeof window.__TAURI_INTERNALS__,
            hasInvoke: !!(window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke),
            hasIpc: typeof window.ipc, readyState: document.readyState, href: location.href
          };
        } catch (_) {}
      };
      try {
        const __pw_result = await (${script});
        if (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
          let __pw_settled = false;
          const __pw_p = window.__TAURI_INTERNALS__.invoke('browser_command_result',
            { id: __pw_id, ok: true, data: __pw_result });
          if (__pw_p && __pw_p.then) {
            __pw_p.then(() => { __pw_settled = true; __pw_diag('invoke-resolved', ''); },
                       (e) => { __pw_settled = true; __pw_diag('invoke-rejected', e); });
            setTimeout(() => { if (!__pw_settled) __pw_diag('invoke-pending-forever', 'invoke 2s 未 settle（疑似 invoke key 静默丢弃）'); }, 2000);
          } else {
            __pw_diag('invoke-no-promise', 'invoke 未返回 Promise');
          }
        } else {
          __pw_diag('no-internals', '__TAURI_INTERNALS__/invoke 不存在（初始化脚本未注入远程页面）');
        }
      } catch(e) {
        if (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
          let __pw_settled = false;
          const __pw_p = window.__TAURI_INTERNALS__.invoke('browser_command_result',
            { id: __pw_id, ok: false, error: String(e && e.message || e) });
          if (__pw_p && __pw_p.then) {
            __pw_p.then(() => { __pw_settled = true; __pw_diag('invoke-resolved-err-path', ''); },
                       (err) => { __pw_settled = true; __pw_diag('invoke-rejected-err-path', err); });
            setTimeout(() => { if (!__pw_settled) __pw_diag('invoke-pending-forever-err-path', 'invoke 2s 未 settle（疑似 invoke key 静默丢弃）'); }, 2000);
          }
        } else {
          __pw_diag('no-internals-err-path', e);
        }
      }
    })()`;

    try {
      await invoke("browser_eval", { tabId: this.tabId, script: wrapped });
    } catch (e) {
      const msg = `Eval failed: ${e}`;
      this.pending.delete(id);
      return { ok: false, data: undefined, error: msg };
    }
    return result;
  }

  /** 获取 DOM 快照（YAML 字符串）。 */
  async getSnapshot(): Promise<string> {
    const resp = await this.evalJs("window.__ava_get_snapshot()");
    if (resp.ok && typeof resp.data === "string") return resp.data;
    throw new Error((resp.error as string) ?? "get_snapshot failed");
  }

  /** 执行命令（对齐后端 BrowserCommand），返回 BrowserResult。 */
  async execute(cmd: BrowserCommand): Promise<BrowserResult> {
    try {
      switch (cmd.type) {
        case "ping":
          return { ok: true, data: "pong", error: null };
        case "eval":
          return this.evalJs(cmd.script);
        case "click":
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.scrollIntoView({block:'center'}); el.click(); return null"));
        case "dblclick":
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.scrollIntoView({block:'center'}); el.dispatchEvent(new MouseEvent('dblclick',{bubbles:true})); return null"));
        case "hover":
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.scrollIntoView({block:'center'}); var r2=el.getBoundingClientRect(); var cx=r2.left+r2.width/2; var cy=r2.top+r2.height/2; el.dispatchEvent(new MouseEvent('mouseenter',{bubbles:true,clientX:cx,clientY:cy})); el.dispatchEvent(new MouseEvent('mouseover',{bubbles:true,clientX:cx,clientY:cy})); return null"));
        case "fill": {
          const t = jsonStr(cmd.text);
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, `el.focus(); el.value=${t}; el.dispatchEvent(new Event('input',{bubbles:true})); el.dispatchEvent(new Event('change',{bubbles:true})); return null`));
        }
        case "type_text": {
          const t = jsonStr(cmd.text);
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, `el.focus(); for(var i=0;i<${t}.length;i++){ var ch=${t}[i]; el.dispatchEvent(new KeyboardEvent('keydown',{key:ch,bubbles:true})); el.value+=ch; el.dispatchEvent(new Event('input',{bubbles:true})); el.dispatchEvent(new KeyboardEvent('keyup',{key:ch,bubbles:true})); } return null`));
        }
        case "press": {
          const k = jsonStr(cmd.key);
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, `el.focus();
            var key=${k};
            var codeMap={'Enter':'Enter','Tab':'Tab','Escape':'Escape','Backspace':'Backspace','Delete':'Delete','Insert':'Insert','Home':'Home','End':'End','PageUp':'PageUp','PageDown':'PageDown','ArrowUp':'ArrowUp','ArrowDown':'ArrowDown','ArrowLeft':'ArrowLeft','ArrowRight':'ArrowRight','Space':'Space',' ':'Space','Control':'ControlLeft','Shift':'ShiftLeft','Alt':'AltLeft','Meta':'MetaLeft'};
            var code=codeMap[key]||key;
            var kcMap={'Enter':13,'Tab':9,'Escape':27,'Backspace':8,'Delete':46,'Insert':45,'Home':36,'End':35,'PageUp':33,'PageDown':34,'ArrowUp':38,'ArrowDown':40,'ArrowLeft':37,'ArrowRight':39,' ':32};
            var kc=kcMap[key]||0;
            var o={key:key,code:code,keyCode:kc,which:kc,bubbles:true,cancelable:true};
            el.dispatchEvent(new KeyboardEvent('keydown',o));
            if(kc!==0||key.length===1){ el.dispatchEvent(new KeyboardEvent('keypress',o)); }
            el.dispatchEvent(new KeyboardEvent('keyup',o));
            if(key==='Enter'){ var f=el.form||(el.closest?el.closest('form'):null); if(f){ if(typeof f.requestSubmit==='function') f.requestSubmit(); else f.submit(); } }
            return null`));
        }
        case "check":
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "if(!el.checked){ el.click(); } return null"));
        case "uncheck":
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "if(el.checked){ el.click(); } return null"));
        case "select_option": {
          const v = jsonStr(cmd.value);
          return this.evalJs(actionJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, `el.value=${v}; el.dispatchEvent(new Event('change',{bubbles:true})); return el.value`));
        }
        case "focus":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "(function(){ el.focus(); return null; })()"));
        case "blur":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "(function(){ el.blur(); return null; })()"));
        case "drag_and_drop": {
          const src = jsonStr(cmd.source);
          const tgt = jsonStr(cmd.target);
          return this.evalJs(`(async function(){
            var dl=Date.now()+${cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS};
            while(Date.now()<dl){
              var s=window.__pw_resolve_selector(${src})[0];
              var t=window.__pw_resolve_selector(${tgt})[0];
              if(s&&t){
                s.scrollIntoView({block:'center'});
                var sr=s.getBoundingClientRect(); var tr=t.getBoundingClientRect();
                var sx=sr.left+sr.width/2,sy=sr.top+sr.height/2;
                var tx=tr.left+tr.width/2,ty=tr.top+tr.height/2;
                var dt=new DataTransfer();
                s.dispatchEvent(new DragEvent('dragstart',{bubbles:true,clientX:sx,clientY:sy,dataTransfer:dt}));
                s.dispatchEvent(new DragEvent('drag',{bubbles:true,clientX:sx,clientY:sy,dataTransfer:dt}));
                t.dispatchEvent(new DragEvent('dragenter',{bubbles:true,clientX:tx,clientY:ty,dataTransfer:dt}));
                t.dispatchEvent(new DragEvent('dragover',{bubbles:true,clientX:tx,clientY:ty,dataTransfer:dt}));
                t.dispatchEvent(new DragEvent('drop',{bubbles:true,clientX:tx,clientY:ty,dataTransfer:dt}));
                s.dispatchEvent(new DragEvent('dragend',{bubbles:true,clientX:tx,clientY:ty,dataTransfer:dt}));
                return null;
              }
              await new Promise(function(r){setTimeout(r,50)});
            }
            throw new Error('timeout waiting for drag source/target');
          })()`);
        }
        case "text_content":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.textContent"));
        case "inner_html":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.innerHTML"));
        case "inner_text":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.innerText"));
        case "get_attribute": {
          const n = jsonStr(cmd.name);
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, `el.getAttribute(${n})`));
        }
        case "input_value":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "el.value||''"));
        case "bounding_box":
          return this.evalJs(queryJs(cmd.selector, cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS, "(function(){ var r2=el.getBoundingClientRect(); return {x:r2.left,y:r2.top,width:r2.width,height:r2.height}; })()"));
        case "is_visible": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`(function(){ var el=document.querySelector(${s}); if(!el) return false; var r=el.getBoundingClientRect(); var st=getComputedStyle(el); return r.width>0&&r.height>0&&st.visibility!=='hidden'&&st.display!=='none'&&parseFloat(st.opacity)>0; })()`);
        }
        case "is_checked": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`(function(){ var el=document.querySelector(${s}); if(!el) return false; return !!el.checked; })()`);
        }
        case "is_disabled": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`(function(){ var el=document.querySelector(${s}); if(!el) return true; return el.disabled===true||el.hasAttribute('disabled'); })()`);
        }
        case "is_editable": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`(function(){ var el=document.querySelector(${s}); if(!el) return false; if(el.disabled||el.readOnly) return false; var tag=el.tagName; return tag==='INPUT'||tag==='TEXTAREA'||tag==='SELECT'||el.isContentEditable; })()`);
        }
        case "all_text_contents": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`Array.from(document.querySelectorAll(${s})).map(function(el){ return el.textContent||''; })`);
        }
        case "all_inner_texts": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`Array.from(document.querySelectorAll(${s})).map(function(el){ return el.innerText||''; })`);
        }
        case "count": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`document.querySelectorAll(${s}).length`);
        }
        case "wait_for_selector": {
          const s = jsonStr(cmd.selector);
          return this.evalJs(`(async function(){ var dl=Date.now()+${cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS}; while(Date.now()<dl){ var el=document.querySelector(${s}); if(el){ var r=el.getBoundingClientRect(); var st=getComputedStyle(el); if(r.width>0&&r.height>0&&st.visibility!=='hidden'&&st.display!=='none') return true; } await new Promise(function(r){setTimeout(r,50)}); } throw new Error('timeout waiting for '+${s}); })()`);
        }
        case "wait_for_function": {
          const e = jsonStr(cmd.expression);
          return this.evalJs(`(async function(){ var dl=Date.now()+${cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS}; while(Date.now()<dl){ try{ var r=(${cmd.expression}); if(r) return r; }catch(ex){} await new Promise(function(r){setTimeout(r,100)}); } throw new Error('waitForFunction timeout: '+${e}); })()`);
        }
        case "title":
          return this.evalJs("document.title");
        case "url":
          return this.evalJs("window.location.href");
        case "content":
          return this.evalJs("document.documentElement.outerHTML");
        case "goto":
          return this.navigate(cmd.url);
        case "reload":
          return this.reload();
        case "go_back":
          return this.evalJs("(function(){ window.history.back(); return null; })()");
        case "go_forward":
          return this.evalJs("(function(){ window.history.forward(); return null; })()");
        case "wait_for_url": {
          const p = jsonStr(cmd.pattern);
          return this.evalJs(`(async function(){ var dl=Date.now()+${cmd.timeout_ms ?? DEFAULT_TIMEOUT_MS}; while(Date.now()<dl){ if(window.location.href.includes(${p})||new RegExp(${p}).test(window.location.href)) return window.location.href; await new Promise(function(r){setTimeout(r,100)}); } throw new Error('timeout waiting for URL matching '+${p}); })()`);
        }
        case "scroll": {
          const dir = jsonStr(cmd.direction ?? "down");
          const dist = jsonStr(cmd.distance ?? "800");
          return this.evalJs(`(function(){ var d = ${dist}; if(typeof d === 'string') d = parseInt(d); window.scrollBy({ top: ${dir} === 'down' ? d : -d, behavior: 'smooth' }); return true; })()`);
        }
        case "screenshot":
          return this.takeScreenshot(cmd.mode ?? "viewport");
        case "close_tab":
          return this.closeTab();
        case "get_snapshot":
          return this.evalJs("window.__ava_get_snapshot()");
        case "save_snapshot": {
          const content = await this.getSnapshot();
          return { ok: true, data: content, error: null };
        }
        case "enable_element_picker":
          return this.setElementPicker(true);
        case "disable_element_picker":
          return this.setElementPicker(false);
        case "install_new_tab_bridge":
          return this.installNewTabBridge();
        default:
          return { ok: false, data: undefined, error: `unsupported command: ${(cmd as { type: string }).type}` };
      }
    } catch (e) {
      return { ok: false, data: undefined, error: String(e instanceof Error ? e.message : e) };
    }
  }

  /** 导航到 URL（使用 native navigate，避免导航中断 eval）。 */
  async navigate(url: string): Promise<BrowserResult> {
    if (!this.webview) return { ok: false, data: undefined, error: "webview not attached" };
    try {
      await invoke("browser_navigate", { tabId: this.tabId, url });
      return { ok: true, data: null, error: null };
    } catch (e) {
      return { ok: false, data: undefined, error: `navigate failed: ${e}` };
    }
  }

  /** 刷新页面。 */
  async reload(): Promise<BrowserResult> {
    if (!this.webview) return { ok: false, data: undefined, error: "webview not attached" };
    try {
      await invoke("browser_reload", { tabId: this.tabId });
      return { ok: true, data: null, error: null };
    } catch (e) {
      return { ok: false, data: undefined, error: `reload failed: ${e}` };
    }
  }

  /**
   * 关闭本 tab：从 browserStore 移除后，由 BrowserView 的「关闭已移除」effect
   * 销毁 webview，CanvasView 的同步 effect 清理对应浏览器 artifact。
   */
  closeTab(): BrowserResult {
    useBrowserStore.getState().closeTab(this.tabId);
    return { ok: true, data: null, error: null };
  }

  /** 截图：SVG fallback（viewport/full），返回 base64 数据。 */
  async takeScreenshot(mode: string): Promise<BrowserResult> {
    const modeJson = jsonStr(mode);
    const script = `
(async function(mode) {
  var w = document.documentElement.scrollWidth;
  var h = document.documentElement.scrollHeight;
  if (mode === "viewport") { w = window.innerWidth; h = window.innerHeight; }
  var clone = document.documentElement.cloneNode(true);
  var styles = '';
  try {
    for (var i = 0; i < document.styleSheets.length; i++) {
      try {
        var rules = document.styleSheets[i].cssRules || document.styleSheets[i].rules;
        if (rules) { for (var j = 0; j < rules.length; j++) { styles += rules[j].cssText + '\\n'; } }
      } catch(e) {}
    }
  } catch(e) {}
  var styleEl = document.createElement('style');
  styleEl.textContent = styles;
  clone.querySelector('head').appendChild(styleEl);
  clone.querySelectorAll('script').forEach(function(s){ s.remove(); });
  var html = new XMLSerializer().serializeToString(clone);
  var svg = '<svg xmlns="http://www.w3.org/2000/svg" width="' + w + '" height="' + h + '">' +
    '<foreignObject width="100%" height="100%">' + html + '</foreignObject></svg>';
  var canvas = document.createElement('canvas');
  canvas.width = w; canvas.height = h;
  var ctx = canvas.getContext('2d');
  var blob = new Blob([svg], { type: 'image/svg+xml;charset=utf-8' });
  var url = URL.createObjectURL(blob);
  return new Promise(function(resolve, reject) {
    var img = new Image();
    img.onload = function() {
      ctx.drawImage(img, 0, 0);
      URL.revokeObjectURL(url);
      try { resolve(canvas.toDataURL('image/png')); } catch(e) { reject(new Error('canvas tainted: ' + e.message)); }
    };
    img.onerror = function() { URL.revokeObjectURL(url); reject(new Error('svg render failed')); };
    img.src = url;
  });
})(${modeJson})`;
    return this.evalJs(script);
  }

  /** 开启/关闭元素拾取器。 */
  async setElementPicker(enabled: boolean): Promise<BrowserResult> {
    try {
      await invoke("set_browser_element_picker", { tabId: this.tabId, enabled });
      return { ok: true, data: null, error: null };
    } catch (e) {
      return { ok: false, data: undefined, error: String(e) };
    }
  }

  /** 安装新标签桥。 */
  async installNewTabBridge(): Promise<BrowserResult> {
    try {
      await invoke("install_browser_new_tab_bridge", { tabId: this.tabId });
      return { ok: true, data: null, error: null };
    } catch (e) {
      return { ok: false, data: undefined, error: String(e) };
    }
  }
}
