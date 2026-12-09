//! 内置浏览器 Tauri 命令：webview 直接持有于 ava-app（薄壳）。
//!
//! 这些命令在 ava-app 进程内闭环：webview 中的 JS 经 `browser_command_result`
//! 上报执行结果，前端 `BrowserPage` 监听 `browser-command-finished` 事件按 id 回填。
//! 元素拾取 / 页面状态 / 新标签桥等事件同样在此 emit，由前端 `useBrowserIntegration`
//! 消费。本实现去除了对 `ava-server` 的直接依赖。

use std::io::Write;

use tauri::{AppHandle, Emitter, Manager};

/// 浏览器命令链路日志：同时输出到 stderr 与 `<data_dir>/logs/browser-cmd.log`。
/// 前端经 `browser_log` 命令、Tauri 侧各命令（eval/navigate/result）统一写入，
/// 与 ava-server.log（边车 tracing）同目录，便于 web_search 全链路排查。
pub fn browser_cmd_log(line: &str) {
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let entry = format!("[{ts}] {line}");
    eprintln!("{entry}");
    let path = ava_harness::transcript::data_dir().join("logs").join("browser-cmd.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{entry}");
    }
}

/// 前端浏览器命令链路日志入口：追加到 browser-cmd.log（见 `browser_cmd_log`）。
#[tauri::command]
pub async fn browser_log(line: String) {
    browser_cmd_log(&line);
}

/// 元素拾取器脚本：注入到 webview。交互为「悬停预览、点击选中」：
/// 悬停仅显示高亮框，点击元素后锁定选中并弹出「添加到对话」按钮（位置固定，
/// 不随后续悬停移动），点击按钮后经 `browser_element_picked` 上报。
const BROWSER_ELEMENT_PICKER_SCRIPT: &str = r#"
(function() {
  if (window.__avaElementPickerInstalled) {
    window.__avaEnableElementPicker();
    return true;
  }
  window.__avaElementPickerInstalled = true;
  window.__avaElementPickerEnabled = false;
  window.__avaPickerSelectedElement = null;
  window.__avaPickerHoverElement = null;

  var overlay = document.createElement('div');
  overlay.id = '__ava_picker_overlay';
  overlay.style.cssText = [
    'position: fixed',
    'top: 0',
    'left: 0',
    'width: 100vw',
    'height: 100vh',
    'z-index: 2147483646'
  ].join(' !important; ');
  overlay.style.setProperty('pointer-events', 'none', 'important');
  overlay.style.setProperty('display', 'none', 'important');

  var highlightBox = document.createElement('div');
  highlightBox.id = '__ava_picker_highlight';
  highlightBox.style.cssText = [
    'position: absolute',
    'border: 2px solid #22c55e',
    'background: rgba(34, 197, 94, 0.12)',
    'box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.4)',
    'border-radius: 4px',
    'transition: all 0.08s ease-out',
    'pointer-events: none'
  ].join(' !important; ');
  highlightBox.style.setProperty('display', 'none', 'important');

  var tagLabel = document.createElement('div');
  tagLabel.id = '__ava_picker_tag';
  tagLabel.style.cssText = [
    'position: absolute',
    'background: #22c55e',
    'color: white',
    'font-size: 10px',
    'font-family: monospace',
    'font-weight: bold',
    'padding: 2px 6px',
    'border-radius: 4px 4px 0 0',
    'pointer-events: none',
    'white-space: nowrap'
  ].join(' !important; ');
  tagLabel.style.setProperty('display', 'none', 'important');

  var tooltip = document.createElement('div');
  tooltip.id = '__ava_picker_tooltip';
  tooltip.style.cssText = [
    'position: absolute',
    'background: #22c55e',
    'color: white',
    'border: none',
    'border-radius: 6px',
    'padding: 4px 10px',
    'box-shadow: 0 2px 8px rgba(34, 197, 94, 0.4)',
    'font-size: 12px',
    'font-weight: 500',
    'pointer-events: auto',
    'cursor: pointer',
    'z-index: 2147483647',
    'user-select: none',
    'white-space: nowrap'
  ].join(' !important; ');
  tooltip.style.setProperty('display', 'none', 'important');
  tooltip.innerHTML = '添加到对话';
  tooltip.onmouseenter = function() { tooltip.style.setProperty('background', '#16a34a', 'important'); };
  tooltip.onmouseleave = function() { tooltip.style.setProperty('background', '#22c55e', 'important'); };

  var hoverBox = document.createElement('div');
  hoverBox.id = '__ava_picker_hover';
  hoverBox.style.cssText = [
    'position: absolute',
    'border: 2px dashed #3b82f6',
    'background: rgba(59, 130, 246, 0.10)',
    'border-radius: 4px',
    'pointer-events: none'
  ].join(' !important; ');
  hoverBox.style.setProperty('display', 'none', 'important');

  highlightBox.appendChild(tagLabel);
  overlay.appendChild(highlightBox);
  overlay.appendChild(hoverBox);
  overlay.appendChild(tooltip);
  document.documentElement.appendChild(overlay);

  function getUniqueSelector(el) {
    if (el.id) return '#' + el.id;
    var path = [];
    var parent = el;
    while (parent && parent.nodeType === 1 && parent !== document.documentElement) {
      var selector = parent.tagName.toLowerCase();
      if (parent.className && typeof parent.className === 'string') {
        var classes = parent.className.trim().split(/\s+/).filter(Boolean).slice(0, 3);
        if (classes.length > 0) selector += '.' + classes.join('.');
      }
      var sameSiblings = Array.from(parent.parentNode.children).filter(function(s) {
        return s.tagName === parent.tagName;
      });
      if (sameSiblings.length > 1) {
        selector += ':nth-of-type(' + (sameSiblings.indexOf(parent) + 1) + ')';
      }
      path.unshift(selector);
      parent = parent.parentNode;
    }
    return path.join(' > ');
  }

  function getXPath(el) {
    if (el.id) return 'id("' + el.id + '")';
    var parts = [];
    for (; el && el.nodeType === 1; el = el.parentNode) {
      var siblings = Array.from(el.parentNode.children).filter(function(s) {
        return s.tagName === el.tagName;
      });
      var index = siblings.indexOf(el) + 1;
      parts.unshift(el.tagName.toLowerCase() + (siblings.length > 1 ? '[' + index + ']' : ''));
    }
    return '/' + parts.join('/');
  }

  function getElementInfo(el) {
    var rect = el.getBoundingClientRect();
    return {
      tagName: el.tagName.toLowerCase(),
      selector: getUniqueSelector(el),
      xpath: getXPath(el),
      text: (el.innerText || el.textContent || '').trim().substring(0, 200),
      innerText: (el.innerText || '').trim().substring(0, 500),
      outerHTML: el.outerHTML,
      rect: { x: rect.left, y: rect.top, width: rect.width, height: rect.height },
      url: window.location.href
    };
  }

  function positionHighlight(el) {
    if (!el) return;
    var rect = el.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    highlightBox.style.setProperty('display', 'block', 'important');
    highlightBox.style.left = rect.left + 'px';
    highlightBox.style.top = rect.top + 'px';
    highlightBox.style.width = rect.width + 'px';
    highlightBox.style.height = rect.height + 'px';
    tagLabel.textContent = el.tagName.toLowerCase();
    tagLabel.style.setProperty('display', 'block', 'important');
    tagLabel.style.left = '-2px';
    tagLabel.style.top = '-18px';
  }

  function positionTooltip(el) {
    if (!el) return;
    var rect = el.getBoundingClientRect();
    var tooltipTop = rect.top - 38;
    var tooltipLeft = rect.left;
    if (tooltipTop < 5) tooltipTop = rect.bottom + 6;
    if (tooltipLeft + 220 > window.innerWidth) tooltipLeft = window.innerWidth - 230;
    tooltip.style.setProperty('display', 'flex', 'important');
    tooltip.style.top = tooltipTop + 'px';
    tooltip.style.left = tooltipLeft + 'px';
  }

  function positionOverlay(el) {
    if (!el) return;
    positionHighlight(el);
    positionTooltip(el);
  }

  function positionHoverPreview(el) {
    if (!el) return;
    var rect = el.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    hoverBox.style.setProperty('display', 'block', 'important');
    hoverBox.style.left = rect.left + 'px';
    hoverBox.style.top = rect.top + 'px';
    hoverBox.style.width = rect.width + 'px';
    hoverBox.style.height = rect.height + 'px';
  }

  function clearHoverPreview() {
    hoverBox.style.setProperty('display', 'none', 'important');
  }

  function hideHighlight() {
    highlightBox.style.setProperty('display', 'none', 'important');
    tagLabel.style.setProperty('display', 'none', 'important');
  }

  function hideOverlay() {
    hideHighlight();
    clearHoverPreview();
    tooltip.style.setProperty('display', 'none', 'important');
  }

  function getElementAtPointer(clientX, clientY) {
    var savedTooltipDisplay = tooltip.style.getPropertyValue('display') || 'none';
    overlay.style.setProperty('pointer-events', 'none', 'important');
    tooltip.style.setProperty('display', 'none', 'important');
    var el = document.elementFromPoint(clientX, clientY);
    overlay.style.setProperty('pointer-events', 'auto', 'important');
    tooltip.style.setProperty('display', savedTooltipDisplay, 'important');
    if (!el || el === document.documentElement || el === document.body) return null;
    return el;
  }

  var hoverTimer = null;
  function handleOverlayMouseMove(e) {
    if (!window.__avaElementPickerEnabled) return;
    var tRect = tooltip.getBoundingClientRect();
    if (tooltip.style.getPropertyValue('display') !== 'none' &&
        e.clientX >= tRect.left && e.clientX <= tRect.right &&
        e.clientY >= tRect.top && e.clientY <= tRect.bottom) return;
    var el = getElementAtPointer(e.clientX, e.clientY);
    window.__avaPickerHoverElement = el;
    var selected = window.__avaPickerSelectedElement;
    if (!el) {
      if (hoverTimer) { clearTimeout(hoverTimer); hoverTimer = null; }
      if (!selected) hideHighlight();
      clearHoverPreview();
      return;
    }
    if (hoverTimer) clearTimeout(hoverTimer);
    hoverTimer = setTimeout(function() {
      var selectedNow = window.__avaPickerSelectedElement;
      if (selectedNow) {
        // 已有选中元素：绿色高亮与 tooltip 保持钉在选中元素上，
        // 悬停其他元素仅以蓝色虚线框预览，tooltip 不再移动。
        if (el === selectedNow) clearHoverPreview();
        else positionHoverPreview(el);
      } else {
        // 未选中：悬停仅预览高亮，不显示「添加到对话」按钮。
        clearHoverPreview();
        positionHighlight(el);
      }
    }, 8);
  }

  function handleOverlayClick(e) {
    if (!window.__avaElementPickerEnabled) return;
    var isTooltipClick = e.target.closest && e.target.closest('#__ava_picker_tooltip');
    if (isTooltipClick) return;
    e.preventDefault();
    e.stopPropagation();
    var el = getElementAtPointer(e.clientX, e.clientY);
    if (!el) return;
    // 点击才选中：锁定元素并固定弹出「添加到对话」按钮。
    window.__avaPickerSelectedElement = el;
    clearHoverPreview();
    positionOverlay(el);
  }

  function handleAddToChat(e) {
    if (e) { e.preventDefault(); e.stopPropagation(); }
    var el = window.__avaPickerSelectedElement || window.__avaPickerHoverElement;
    if (!el) return;
    var info = getElementInfo(el);
    if (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
      window.__TAURI_INTERNALS__.invoke('browser_element_picked', {
        tabId: '__TAB_ID__',
        element: info
      }).then(function() { disablePicker(true); }).catch(function(err) {
        console.warn('[picker] invoke failed:', err);
        disablePicker(true);
      });
    } else {
      disablePicker(true);
    }
  }

  function handleKeyDown(e) {
    if (!window.__avaElementPickerEnabled) return;
    if (e.key === 'Escape') { e.preventDefault(); disablePicker(false); }
    if ((e.key === 'Enter') && (window.__avaPickerSelectedElement || window.__avaPickerHoverElement)) {
      e.preventDefault();
      handleAddToChat(e);
    }
  }

  function updatePickerState() {
    if (window.__avaElementPickerEnabled) {
      overlay.style.setProperty('display', 'block', 'important');
      overlay.style.setProperty('pointer-events', 'auto', 'important');
      document.body.style.cursor = 'crosshair';
      hideOverlay();
    } else {
      if (hoverTimer) { clearTimeout(hoverTimer); hoverTimer = null; }
      overlay.style.setProperty('display', 'none', 'important');
      overlay.style.setProperty('pointer-events', 'none', 'important');
      document.body.style.cursor = '';
      hideOverlay();
      window.__avaPickerSelectedElement = null;
      window.__avaPickerHoverElement = null;
    }
  }

  function enablePicker() {
    window.__avaElementPickerEnabled = true;
    updatePickerState();
  }

  function disablePicker(picked) {
    window.__avaElementPickerEnabled = false;
    updatePickerState();
    if (!picked && window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
      window.__TAURI_INTERNALS__.invoke('browser_element_picked', {
        tabId: '__TAB_ID__',
        element: null
      }).catch(function() {});
    }
  }

  tooltip.addEventListener('click', handleAddToChat);
  overlay.addEventListener('mousemove', handleOverlayMouseMove);
  overlay.addEventListener('click', handleOverlayClick, true);
  document.addEventListener('keydown', handleKeyDown, true);

  window.__avaEnableElementPicker = enablePicker;
  window.__avaDisableElementPicker = disablePicker;

  enablePicker();
  return true;
})()
"#;

/// 新标签桥脚本：拦截 window.open 与链接点击，路由到内置浏览器新标签。
const BROWSER_NEW_TAB_BRIDGE_SCRIPT: &str = r#"
(function() {
  if (window.__avaNewTabBridgeInstalled) return true;
  window.__avaNewTabBridgeInstalled = true;

  function emitBrowserState(isLoading) {
    if (!(window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke)) return;
    try {
      window.__TAURI_INTERNALS__.invoke('browser_page_state_changed', {
        tabId: '__TAB_ID__',
        url: window.location.href,
        title: document.title || window.location.hostname || window.location.href,
        isLoading: !!isLoading
      });
    } catch (_) {}
  }

  function isBrowserHandledUrl(url) {
    return /^https?:\/\//i.test(url) || /^file:\/\//i.test(url) || /^about:blank/i.test(url);
  }

  function diagLog(line) {
    try {
      var invokeFn = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
      if (invokeFn) {
        var p = invokeFn('browser_log', { line: '[bridge tab=__TAB_ID__] ' + line });
        if (p && typeof p.catch === 'function') p.catch(function() {});
      }
    } catch (_) {}
  }

  function resolveUrl(url) {
    try { return new URL(String(url || ''), window.location.href).href; } catch (_) { return ''; }
  }

  function fallbackOpen(url, target, features) {
    if (originalOpen) return originalOpen.call(window, url, target || '_blank', features);
    try { window.location.href = url; } catch (_) {}
    return null;
  }

  function openInAvaTab(url, fallbackTarget, fallbackFeatures) {
    var resolved = resolveUrl(url);
    if (!resolved || !isBrowserHandledUrl(resolved)) return false;
    var invokeFn = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (invokeFn) {
      try {
        var promise = invokeFn('open_browser_tab', { url: resolved });
        if (promise && typeof promise.catch === 'function') {
          promise.catch(function(err) {
            diagLog('[openInAvaTab] invoke rejected: ' + err + ' -> fallback');
            fallbackOpen(resolved, fallbackTarget, fallbackFeatures);
          });
        }
      } catch (e) {
        diagLog('[openInAvaTab] invoke threw: ' + e + ' -> fallback');
        fallbackOpen(resolved, fallbackTarget, fallbackFeatures);
      }
      return true;
    }
    return false;
  }

  var originalOpen = window.open;
  window.open = function(url, target, features) {
    var normalizedTarget = String(target || '_blank').toLowerCase();
    var isNewTabTarget = normalizedTarget === '_blank' || normalizedTarget === '_new' || normalizedTarget === '';
    if (isNewTabTarget) {
      // 空 url（window.open('', '_blank')）按 about:blank 处理，仍路由到新标签。
      var candidate = (url && String(url)) || 'about:blank';
      if (openInAvaTab(candidate, target || '_blank', features)) return null;
    }
    return originalOpen ? originalOpen.apply(window, arguments) : null;
  };

  function linkFromEvent(event) {
    var target = event.target;
    if (!target || !target.closest) return null;
    return target.closest('a[href]');
  }

  function shouldOpenLinkInNewTab(event, anchor) {
    var target = String(anchor.getAttribute('target') || '').toLowerCase();
    return event.button === 1 || event.ctrlKey || event.metaKey || event.shiftKey ||
      (target && target !== '_self' && target !== '_parent' && target !== '_top');
  }

  function isPlainPrimaryClick(event) {
    return event.type === 'click' && event.button === 0 &&
      !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey;
  }

  function navigateCurrentTab(url) { emitBrowserState(true); window.location.href = url; }

  function handleLinkEvent(event) {
    var anchor = linkFromEvent(event);
    if (!anchor || !shouldOpenLinkInNewTab(event, anchor)) return;
    var href = anchor.href || anchor.getAttribute('href');
    if (!href || /^(javascript|mailto|tel):/i.test(href)) return;
    var resolved = resolveUrl(href);
    if (!resolved || !isBrowserHandledUrl(resolved)) return;
    if (isPlainPrimaryClick(event)) {
      event.preventDefault();
      event.stopPropagation();
      if (event.stopImmediatePropagation) event.stopImmediatePropagation();
      // 期望逻辑：需新标签的链接（target=_blank 等）在 Canvas 面板新标签页打开；
      // 新标签打开失败时回退为当前页导航，而非放行默认行为（会被 WebView2 吞掉）。
      if (openInAvaTab(href, '_blank')) return;
      navigateCurrentTab(resolved);
      return;
    }
    if (openInAvaTab(href, '_blank')) {
      event.preventDefault();
      event.stopPropagation();
      if (event.stopImmediatePropagation) event.stopImmediatePropagation();
    }
  }

  window.addEventListener('click', handleLinkEvent, true);
  window.addEventListener('auxclick', handleLinkEvent, true);
  document.addEventListener('click', handleLinkEvent, true);
  document.addEventListener('auxclick', handleLinkEvent, true);

  function emitReadySoon() {
    setTimeout(function() { emitBrowserState(false); }, 0);
    setTimeout(function() { emitBrowserState(false); }, 400);
    setTimeout(function() { emitBrowserState(false); }, 1200);
  }

  window.addEventListener('load', emitReadySoon, true);
  document.addEventListener('readystatechange', function() {
    if (document.readyState === 'interactive' || document.readyState === 'complete') emitReadySoon();
  }, true);
  window.addEventListener('popstate', function() { emitBrowserState(false); }, true);
  window.addEventListener('hashchange', function() { emitBrowserState(false); }, true);
  emitReadySoon();

  document.addEventListener('submit', function(event) {
    var form = event.target;
    if (!form || String(form.target || '').toLowerCase() !== '_blank') return;
    var method = String(form.method || 'get').toLowerCase();
    if (method !== 'get') return;
    var action = resolveUrl(form.action || window.location.href);
    if (!action) return;
    try {
      var url = new URL(action);
      var data = new FormData(form);
      data.forEach(function(value, key) { if (typeof value === 'string') url.searchParams.append(key, value); });
      if (openInAvaTab(url.href, '_blank')) { event.preventDefault(); event.stopPropagation(); }
    } catch (_) {}
  }, true);

  return true;
})()
"#;

/// webview 中 JS 执行结果的回传入口：emit `browser-command-finished` 事件，
/// 前端 `BrowserPage` 按 id 回填 Promise。
#[tauri::command]
pub async fn browser_command_result(
    app: AppHandle,
    id: String,
    ok: bool,
    data: Option<serde_json::Value>,
    error: Option<String>,
) {
    // 诊断日志：确认远程页面 invoke 是否到达 Rust（未到达 = ACL 仍拦截或桥未注入）。
    browser_cmd_log(&format!(
        "[browser_command_result] id={} ok={} data_len={} error={}",
        id,
        ok,
        data.as_ref().map(|d| d.to_string().len()).unwrap_or(0),
        error.as_deref().unwrap_or("-")
    ));
    let _ = app.emit(
        "browser-command-finished",
        serde_json::json!({ "id": id, "ok": ok, "data": data, "error": error }),
    );
}

/// 在指定 tab 的 webview 中执行 JS 脚本（eval 桥接）。
/// 执行结果由脚本内 `browser_command_result` 回传，本命令仅负责注入执行。
#[tauri::command]
pub async fn browser_eval(app: AppHandle, tab_id: String, script: String) -> Result<(), String> {
    let label = format!("browser-webview-{}", tab_id);
    browser_cmd_log(&format!(
        "[browser_eval] tab={} script_len={}",
        tab_id,
        script.len()
    ));
    let webview = app.get_webview(&label).ok_or_else(|| {
        browser_cmd_log(&format!("[browser_eval] webview 未找到: {label}"));
        format!("browser webview not found: {}", label)
    })?;
    webview.eval(&script).map_err(|e| {
        browser_cmd_log(&format!("[browser_eval] eval 执行失败: tab={tab_id} err={e}"));
        format!("failed to eval in browser webview: {}", e)
    })?;
    browser_cmd_log(&format!("[browser_eval] 注入完成: tab={tab_id}"));
    Ok(())
}

/// 读取指定 tab webview 的当前 URL。
/// 诊断用途：远程页面 IPC 被拦截时，注入脚本将诊断数据写入 `location.hash`，
/// 前端经此命令读回（不依赖被拦截的 IPC 通道）。
#[tauri::command]
pub async fn browser_get_url(app: AppHandle, tab_id: String) -> Result<String, String> {
    let label = format!("browser-webview-{}", tab_id);
    let webview = app
        .get_webview(&label)
        .ok_or_else(|| format!("browser webview not found: {}", label))?;
    webview
        .url()
        .map(|u| u.to_string())
        .map_err(|e| e.to_string())
}

/// 导航指定 tab 的 webview 到 URL（使用 native navigate，避免导航中断 eval）。
#[tauri::command]
pub async fn browser_navigate(app: AppHandle, tab_id: String, url: String) -> Result<(), String> {
    let label = format!("browser-webview-{}", tab_id);
    browser_cmd_log(&format!("[browser_navigate] tab={} url={}", tab_id, url));
    let webview = app.get_webview(&label).ok_or_else(|| {
        browser_cmd_log(&format!("[browser_navigate] webview 未找到: {label}"));
        format!("browser webview not found: {}", label)
    })?;
    let parsed = url
        .parse::<tauri::Url>()
        .map_err(|e| format!("invalid url: {}", e))?;
    webview
        .navigate(parsed)
        .map_err(|e| {
            browser_cmd_log(&format!("[browser_navigate] 导航失败: tab={tab_id} err={e}"));
            format!("failed to navigate browser webview: {}", e)
        })?;
    browser_cmd_log(&format!("[browser_navigate] 导航已发起: tab={}", tab_id));
    Ok(())
}

/// 刷新指定 tab 的 webview。
#[tauri::command]
pub async fn browser_reload(app: AppHandle, tab_id: String) -> Result<(), String> {
    let label = format!("browser-webview-{}", tab_id);
    let webview = app
        .get_webview(&label)
        .ok_or_else(|| format!("browser webview not found: {}", label))?;
    webview
        .eval("window.location.reload()")
        .map_err(|e| format!("failed to reload browser webview: {}", e))
}

/// 页面状态变化（加载/URL/标题）上报：emit `browser-page-state-changed`。
#[tauri::command]
pub async fn browser_page_state_changed(
    app: AppHandle,
    tab_id: String,
    url: Option<String>,
    title: Option<String>,
    is_loading: Option<bool>,
) {
    let _ = app.emit(
        "browser-page-state-changed",
        serde_json::json!({
            "tab_id": tab_id,
            "url": url,
            "title": title,
            "is_loading": is_loading
        }),
    );
}

/// 元素拾取结果上报：emit `browser-element-picked`（element 为 null 时 emit 禁用事件）。
#[tauri::command]
pub async fn browser_element_picked(
    app: AppHandle,
    tab_id: String,
    element: Option<serde_json::Value>,
) {
    if let Some(elem) = element {
        let _ = app.emit(
            "browser-element-picked",
            serde_json::json!({
                "tab_id": tab_id,
                "element": elem,
                "timestamp": chrono::Utc::now().timestamp_millis()
            }),
        );
    } else {
        let _ = app.emit(
            "browser-picker-disabled",
            serde_json::json!({
                "tab_id": tab_id,
                "timestamp": chrono::Utc::now().timestamp_millis()
            }),
        );
    }
}

/// 开启/关闭指定 tab 的元素拾取器。
#[tauri::command]
pub async fn set_browser_element_picker(
    app: AppHandle,
    tab_id: String,
    enabled: bool,
) -> Result<(), String> {
    let label = format!("browser-webview-{}", tab_id);
    let webview = app
        .get_webview(&label)
        .ok_or_else(|| format!("browser webview not found: {}", label))?;
    if enabled {
        let script = BROWSER_ELEMENT_PICKER_SCRIPT.replace("__TAB_ID__", &tab_id);
        webview
            .eval(&script)
            .map_err(|e| format!("failed to enable element picker: {}", e))
    } else {
        webview
            .eval("if (window.__avaDisableElementPicker) window.__avaDisableElementPicker();")
            .map_err(|e| format!("failed to disable element picker: {}", e))
    }
}

/// 安装新标签桥到指定 tab 的 webview。
#[tauri::command]
pub async fn install_browser_new_tab_bridge(app: AppHandle, tab_id: String) -> Result<(), String> {
    let label = format!("browser-webview-{}", tab_id);
    let webview = app
        .get_webview(&label)
        .ok_or_else(|| format!("browser webview not found: {}", label))?;
    let script = BROWSER_NEW_TAB_BRIDGE_SCRIPT.replace("__TAB_ID__", &tab_id);
    webview
        .eval(&script)
        .map_err(|e| format!("failed to install browser new-tab bridge: {}", e))
}

/// 打开新标签：emit `browser-interaction`（open），返回 tab_id。
#[tauri::command]
pub async fn open_browser_tab(app: AppHandle, url: Option<String>) -> Result<String, String> {
    let tab_id = chrono::Utc::now().timestamp_millis().to_string();
    let url = url.unwrap_or_else(|| "https://www.bing.com".to_string());
    // 诊断日志：新标签桥 invoke 是否到达 Rust（未到达 = ACL 拦截或桥未注入）。
    browser_cmd_log(&format!("[open_browser_tab] tab_id={tab_id} url={url}"));
    let _ = app.emit(
        "browser-interaction",
        serde_json::json!({
            "type": "open",
            "payload": { "tab_id": tab_id, "url": url },
            "timestamp": chrono::Utc::now().timestamp_millis()
        }),
    );
    Ok(tab_id)
}

/// 关闭标签：emit `browser-interaction`（close_tab）。
#[tauri::command]
pub async fn close_browser_tab(app: AppHandle, tab_id: String) {
    let _ = app.emit(
        "browser-interaction",
        serde_json::json!({
            "type": "close_tab",
            "payload": { "tab_id": tab_id },
            "timestamp": chrono::Utc::now().timestamp_millis()
        }),
    );
}

/// 刷新标签：emit `browser-interaction`（reload）。
#[tauri::command]
pub async fn reload_browser_tab(app: AppHandle, tab_id: String) {
    let _ = app.emit(
        "browser-interaction",
        serde_json::json!({
            "type": "reload",
            "payload": { "tab_id": tab_id },
            "timestamp": chrono::Utc::now().timestamp_millis()
        }),
    );
}

/// 后退：emit `browser-interaction`（go_back）。
#[tauri::command]
pub async fn go_back_browser_tab(app: AppHandle, tab_id: String) {
    let _ = app.emit(
        "browser-interaction",
        serde_json::json!({
            "type": "go_back",
            "payload": { "tab_id": tab_id },
            "timestamp": chrono::Utc::now().timestamp_millis()
        }),
    );
}

/// 前进：emit `browser-interaction`（go_forward）。
#[tauri::command]
pub async fn go_forward_browser_tab(app: AppHandle, tab_id: String) {
    let _ = app.emit(
        "browser-interaction",
        serde_json::json!({
            "type": "go_forward",
            "payload": { "tab_id": tab_id },
            "timestamp": chrono::Utc::now().timestamp_millis()
        }),
    );
}

/// 保存浏览器截图（base64 → 文件）。
#[tauri::command]
pub async fn save_browser_screenshot(path: String, base64_data: String) -> Result<(), String> {
    let base64_str = base64_data
        .split_once(',')
        .map(|(_, rest)| rest)
        .unwrap_or(&base64_data);
    use base64::{engine::general_purpose, Engine as _};
    let bytes = general_purpose::STANDARD
        .decode(base64_str)
        .map_err(|e| format!("Base64 decode error: {}", e))?;
    if let Some(parent) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(())
}

/// 保存浏览器快照（文本 → 文件）。
#[tauri::command]
pub async fn save_browser_snapshot(path: String, content: String) -> Result<(), String> {
    if let Some(parent) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, content).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{BROWSER_ELEMENT_PICKER_SCRIPT, BROWSER_NEW_TAB_BRIDGE_SCRIPT};

    #[test]
    fn element_picker_script_contains_core_primitives() {
        assert!(BROWSER_ELEMENT_PICKER_SCRIPT.contains("__avaEnableElementPicker"));
        assert!(BROWSER_ELEMENT_PICKER_SCRIPT.contains("__avaDisableElementPicker"));
        assert!(BROWSER_ELEMENT_PICKER_SCRIPT.contains("browser_element_picked"));
        assert!(BROWSER_ELEMENT_PICKER_SCRIPT.contains("getUniqueSelector"));
        assert!(BROWSER_ELEMENT_PICKER_SCRIPT.contains("getElementAtPointer"));
    }

    #[test]
    fn new_tab_bridge_routes_blank_targets_to_builtin_browser_tabs() {
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("open_browser_tab"));
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("window.open"));
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("browser_page_state_changed"));
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("isPlainPrimaryClick"));
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("fallbackOpen"));
        // 需新标签的链接普通左键点击也路由到新标签（失败才回退当前页导航）。
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("if (openInAvaTab(href, '_blank')) return;"));
        // 空 url 的 window.open 按 about:blank 处理，仍路由到新标签。
        assert!(BROWSER_NEW_TAB_BRIDGE_SCRIPT.contains("about:blank"));
    }
}
