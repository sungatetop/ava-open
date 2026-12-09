//! 浏览器控制 Agent 工具集：将浏览器控制能力暴露为引擎可调用的原生 `AgentTool`。
//!
//! 基于 `BrowserControlService`（管理 ava-daemon + Chrome Extension），
//! 通过 HTTP 向 daemon 发送命令，控制用户真实浏览器（保留登录态与 Cookie）。
//!
//! 工具命名前缀 `browser_control_` 区分于其它浏览器工具。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use crate::browser_control::{BrowserControlService, DaemonCommandResult};

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 浏览器控制工具集（绑定 BrowserControlService）。
pub struct BrowserControlTools {
    service: Arc<BrowserControlService>,
}

impl BrowserControlTools {
    pub fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }

    /// 生成全部浏览器控制工具列表。
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let svc = Arc::clone(&self.service);
        vec![
            Arc::new(BrowserControlStatusTool::new(svc.clone())),
            Arc::new(BrowserControlNavigateTool::new(svc.clone())),
            Arc::new(BrowserControlExecTool::new(svc.clone())),
            Arc::new(BrowserControlTabsListTool::new(svc.clone())),
            Arc::new(BrowserControlTabsCreateTool::new(svc.clone())),
            Arc::new(BrowserControlTabsCloseTool::new(svc.clone())),
            Arc::new(BrowserControlTabsActivateTool::new(svc.clone())),
            Arc::new(BrowserControlScreenshotTool::new(svc.clone())),
            Arc::new(BrowserControlCdpTool::new(svc.clone())),
            Arc::new(BrowserControlInsertTextTool::new(svc.clone())),
            Arc::new(BrowserControlSetFileInputTool::new(svc.clone())),
            Arc::new(BrowserControlAccessibilityTool::new(svc.clone())),
            Arc::new(BrowserControlNetworkCaptureTool::new(svc.clone())),
            Arc::new(BrowserControlCloseWindowTool::new(svc)),
        ]
    }
}

// ============================================================================
// 辅助函数
// ============================================================================

/// 确保 daemon 已启动；若未运行则尝试自动启动。
async fn ensure_daemon_running(service: &BrowserControlService) -> Result<bool, String> {
    if service.is_running().await {
        return Ok(false);
    }
    service.start().await.map(|_| true)
}

/// 前置自检：验证功能开关、daemon 运行状态和扩展连接状态。
/// 不满足则返回错误提示；满足则返回 None 继续执行。
async fn check_readiness(service: &BrowserControlService) -> Result<(), String> {
    if !service.enabled() {
        return Err("浏览器控制功能未开启，请在「设置 > 浏览器控制」中开启".into());
    }
    let status = service.status().await;
    if !status.running {
        return Err("浏览器控制服务未运行，请稍后重试（开启状态下会自动重拉守护进程）".into());
    }
    if !status.extension_connected {
        return Err(
            "浏览器扩展未连接，请打开已安装 Ava Browser Control 扩展的浏览器并确认扩展已启用"
                .into(),
        );
    }
    Ok(())
}

/// 将 DaemonCommandResult 转换为统一的成功/失败 Value。
fn result_from_daemon(r: DaemonCommandResult, success_message: &str) -> Value {
    if r.ok {
        json!({ "ok": true, "message": success_message, "data": r.data })
    } else {
        json!({ "ok": false, "error": r.error.unwrap_or_else(|| "Unknown error".into()) })
    }
}

/// 把 daemon 截图结果规范化为统一 ToolResult 规范的标准图片块（Anthropic 标准图片块格式）：
/// `{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "..." } }`
/// 引擎据此提取多模态输入并收敛模型可见文本；前端 detectMedia 原生识别，无需猜测。
/// daemon 返回结构异常时回退原始包装，便于排查协议问题。
fn screenshot_result(r: DaemonCommandResult, format: &str) -> Value {
    if !r.ok {
        return json!({ "ok": false, "error": r.error.unwrap_or_else(|| "Unknown error".into()) });
    }
    let data = r
        .data
        .as_ref()
        .and_then(|d| d.get("data"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    match data {
        Some(data) => json!({
            "type": "image",
            "source": { "type": "base64", "media_type": format!("image/{format}"), "data": data },
        }),
        None => result_from_daemon(r, "截图完成"),
    }
}

// ============================================================================
// 工具实现
// ============================================================================

/// 查询 daemon 与扩展连接状态（必要时自动启动 daemon）。
struct BrowserControlStatusTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlStatusTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlStatusTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlStatus".into(),
            description: Some(
                "Check the browser control service (ava-daemon) status and the Chrome extension connection. Auto-starts the daemon if not running. Use it to verify availability before other browser control operations. These tools control the user's real Chrome browser (external), NOT the app's built-in browser (use BuiltinBrowser* for that)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "auto_start": {
                        "type": "boolean",
                        "description": "Auto-start the daemon if not running (default true)",
                        "default": true
                    }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let auto_start = arguments["auto_start"].as_bool().unwrap_or(true);

            if auto_start {
                ensure_daemon_running(&service)
                    .await
                    .map_err(ToolFailure::message)?;
            }

            let status = service.status().await;
            Ok(native_result(json!({
                "ok": true,
                "running": status.running,
                "pid": status.pid,
                "port": status.port,
                "extension_connected": status.extension_connected,
                "extension_version": status.extension_version,
            })))
        })
    }
}

/// 导航到指定 URL。
struct BrowserControlNavigateTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlNavigateTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlNavigateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlNavigate".into(),
            description: Some(
                "Navigate to a URL in a tab of the user's real browser (external Chrome + Ava extension bridge). \
                 Check BrowserControlStatus first to confirm the extension is connected. \
                 Note: this controls the user's external real browser, NOT the app's built-in browser (WebSearch/WebFetch use the built-in browser and plain HTTP)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Target URL (must include http:// or https://)" },
                    "tab_id": { "type": "integer", "description": "Target tab ID (optional; navigates the active tab if omitted)" }
                },
                "required": ["url"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let url = arguments["url"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("url is required"))?
                .to_string();
            check_readiness(&service)
                .await
                .map_err(ToolFailure::message)?;

            let mut params = json!({ "url": url });
            let mut target_tab = arguments["tab_id"].as_i64();
            if target_tab.is_none() {
                // 无 tab_id：显式解析活动标签再导航。扩展侧 `currentWindow`
                // 语义（MV3 service worker 取最近聚焦窗口）不可靠，曾观测到
                // 返回 ok 但实际导航到了别的标签（观感 no-op）；列表解析失败
                // 时保持旧行为（扩展自行取活动标签）。
                if let Ok(r) = service.send_command("tabs", json!({ "sub": "list" })).await {
                    if r.ok {
                        let tabs = r
                            .data
                            .as_ref()
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        target_tab = tabs
                            .iter()
                            .find(|t| t["active"].as_bool().unwrap_or(false))
                            .or_else(|| tabs.first())
                            .and_then(|t| t["id"].as_i64());
                    }
                }
                if let Some(id) = target_tab {
                    params["tabId"] = json!(id);
                }
            }
            let r = service
                .send_command("navigate", params)
                .await
                .map_err(ToolFailure::message)?;
            // 落点校验：扩展固定等 500ms 后回读标签 URL，页面加载慢时会回
            // 旧 URL；轮询 tabs list 兜底确认（最多 2s），仍不一致则在消息中
            // 显式标注（重定向属合法偏差，不判失败）。
            let mut r = r;
            let want_tab = target_tab;
            let mut actual_url = r
                .data
                .as_ref()
                .and_then(|d| d["url"].as_str())
                .unwrap_or_default()
                .to_string();
            if r.ok && actual_url != url {
                for _ in 0..4usize {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    let Ok(list) = service.send_command("tabs", json!({ "sub": "list" })).await
                    else {
                        break;
                    };
                    let Some(tabs) = list.data.as_ref().and_then(Value::as_array) else {
                        break;
                    };
                    let found = tabs
                        .iter()
                        .filter(|t| want_tab.is_none_or(|tid| t["id"].as_i64() == Some(tid)))
                        .find(|t| !t["url"].as_str().unwrap_or_default().is_empty());
                    if let Some(t) = found {
                        actual_url = t["url"].as_str().unwrap_or_default().to_string();
                    }
                    if actual_url == url {
                        break;
                    }
                }
                if let Some(data) = r.data.as_mut() {
                    data["url"] = json!(actual_url);
                }
            }
            let note = if r.ok && !actual_url.is_empty() && actual_url != url {
                format!("已导航到: {url}（注意：标签当前 URL 为 {actual_url}，可能为重定向或未生效）")
            } else {
                format!("已导航到: {url}")
            };
            Ok(native_result(result_from_daemon(r, &note)))
        })
    }
}

/// 在页面执行 JavaScript。
struct BrowserControlExecTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlExecTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlExecTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlExec".into(),
            description: Some(
                "Evaluate a JavaScript expression in a tab of the user's real browser and return the result. Supports async expressions (awaitPromise). Use it to read page content, manipulate the DOM, or call page APIs."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "expression": { "type": "string", "description": "JavaScript expression to evaluate" },
                    "tab_id": { "type": "integer", "description": "Target tab ID (optional; runs in the active tab if omitted)" },
                    "await_promise": { "type": "boolean", "description": "Await promises before returning (default false)", "default": false },
                    "return_by_value": { "type": "boolean", "description": "Return the result by value (default true)", "default": true }
                },
                "required": ["expression"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 运行在用户真实浏览器（已登录会话）中，风险高于应用内 webview。
        ToolMetadata::exec("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let expression = arguments["expression"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("expression is required"))?
                .to_string();
            check_readiness(&service)
                .await
                .map_err(ToolFailure::message)?;

            let mut params = json!({ "expression": expression });
            if let Some(tab_id) = arguments["tab_id"].as_i64() {
                params["tabId"] = json!(tab_id);
            }
            if let Some(ap) = arguments["await_promise"].as_bool() {
                params["awaitPromise"] = json!(ap);
            }
            if let Some(rbv) = arguments["return_by_value"].as_bool() {
                params["returnByValue"] = json!(rbv);
            }
            let r = service
                .send_command("exec", params)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(r, "JavaScript 执行完成")))
        })
    }
}

/// 列出所有标签页。
struct BrowserControlTabsListTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlTabsListTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlTabsListTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlTabsList".into(),
            description: Some(
                "List all open tabs of the user's real browser, returning each tab's ID, URL, title and active state."
                    .into(),
            ),
            input_schema: json!({ "type": "object", "properties": {} }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("browser")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            check_readiness(&service)
                .await
                .map_err(ToolFailure::message)?;
            let r = service
                .send_command("tabs", json!({ "sub": "list" }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(r, "已获取标签页列表")))
        })
    }
}

/// 创建新标签页。
struct BrowserControlTabsCreateTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlTabsCreateTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlTabsCreateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlTabsCreate".into(),
            description: Some(
                "Create a new tab in the user's real browser and open the given URL.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "URL to open in the new tab (default about:blank)" },
                    "active": { "type": "boolean", "description": "Whether to activate the new tab (default true)", "default": true }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let url = arguments["url"]
                .as_str()
                .unwrap_or("about:blank")
                .to_string();
            let active = arguments["active"].as_bool().unwrap_or(true);
            let r = service
                .send_command(
                    "tabs",
                    json!({ "sub": "create", "url": url, "active": active }),
                )
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(
                r,
                &format!("已创建新标签页: {url}"),
            )))
        })
    }
}

/// 关闭标签页。
struct BrowserControlTabsCloseTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlTabsCloseTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlTabsCloseTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlTabsClose".into(),
            description: Some("Close the given tab in the user's real browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "ID of the tab to close" }
                },
                "required": ["tab_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let r = service
                .send_command("tabs", json!({ "sub": "close", "tabId": tab_id }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(
                r,
                &format!("已关闭标签页: {tab_id}"),
            )))
        })
    }
}

/// 激活标签页。
struct BrowserControlTabsActivateTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlTabsActivateTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlTabsActivateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlTabsActivate".into(),
            description: Some(
                "Activate (switch to) the given tab in the user's real browser.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "ID of the tab to activate" }
                },
                "required": ["tab_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let r = service
                .send_command("tabs", json!({ "sub": "activate", "tabId": tab_id }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(
                r,
                &format!("已激活标签页: {tab_id}"),
            )))
        })
    }
}

/// 页面截图。
struct BrowserControlScreenshotTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlScreenshotTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlScreenshotTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlScreenshot".into(),
            description: Some(
                "Capture a screenshot of a tab in the user's real browser, returning base64-encoded PNG/JPEG data. Supports viewport or full-page capture."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Target tab ID (optional; captures the active tab if omitted)" },
                    "full_page": { "type": "boolean", "description": "Capture the whole page (default false, viewport only)", "default": false },
                    "format": { "type": "string", "enum": ["png", "jpeg"], "description": "Image format (default png)", "default": "png" },
                    "quality": { "type": "integer", "description": "JPEG quality 0-100 (only for format=jpeg)" }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            check_readiness(&service)
                .await
                .map_err(ToolFailure::message)?;
            let mut params = json!({});
            if let Some(tab_id) = arguments["tab_id"].as_i64() {
                params["tabId"] = json!(tab_id);
            }
            if let Some(fp) = arguments["full_page"].as_bool() {
                params["fullPage"] = json!(fp);
            }
            // 格式显式下发（缺省 png），保证 media_type 与实际编码一致。
            let format = arguments["format"].as_str().unwrap_or("png").to_string();
            params["format"] = json!(format);
            if let Some(q) = arguments["quality"].as_i64() {
                params["quality"] = json!(q);
            }
            let r = service
                .send_command("screenshot", params)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(screenshot_result(r, &format)))
        })
    }
}

/// 原始 CDP 命令透传。
struct BrowserControlCdpTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlCdpTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlCdpTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlCdp".into(),
            description: Some(
                "Send a raw Chrome DevTools Protocol (CDP) command to the user's real browser. For advanced scenarios not covered by other browser control tools (e.g. Performance, DOM, Emulation domains). Reference: https://chromedevtools.github.io/devtools-protocol/"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Target tab ID" },
                    "method": { "type": "string", "description": "CDP method name, e.g. 'Page.reload', 'DOM.getDocument', 'Performance.getMetrics'" },
                    "cdp_params": { "type": "object", "description": "CDP method parameters object (optional)" }
                },
                "required": ["tab_id", "method"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "browser".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let method = arguments["method"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("method is required"))?
                .to_string();
            let mut params = json!({ "tabId": tab_id, "method": method });
            if let Some(cdp_params) = arguments.get("cdp_params") {
                params["params"] = cdp_params.clone();
            }
            let r = service
                .send_command("cdp", params)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(
                r,
                &format!("CDP 命令 {method} 执行完成"),
            )))
        })
    }
}

/// 文本输入（向当前聚焦元素）。
struct BrowserControlInsertTextTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlInsertTextTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlInsertTextTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlInsertText".into(),
            description: Some(
                "Insert text into the currently focused input element in the user's real browser (via CDP Input.insertText). Use it for form filling, search box input, etc."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Target tab ID" },
                    "text": { "type": "string", "description": "Text to insert" }
                },
                "required": ["tab_id", "text"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let text = arguments["text"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("text is required"))?
                .to_string();
            let r = service
                .send_command("insert-text", json!({ "tabId": tab_id, "text": text }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(r, "文本已插入")))
        })
    }
}

/// 文件上传（设置 file input）。
struct BrowserControlSetFileInputTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlSetFileInputTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlSetFileInputTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlSetFileInput".into(),
            description: Some(
                "Set file paths on a file input element in the user's real browser (via CDP DOM.setFileInputFiles). Use it for file upload scenarios."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Target tab ID" },
                    "selector": { "type": "string", "description": "CSS selector of the file input element" },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Absolute paths of the files to upload"
                    }
                },
                "required": ["tab_id", "selector", "files"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("selector is required"))?
                .to_string();
            let files = arguments["files"].clone();
            let r = service
                .send_command(
                    "set-file-input",
                    json!({ "tabId": tab_id, "selector": selector, "files": files }),
                )
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(r, "文件已设置到输入元素")))
        })
    }
}

/// 获取可访问性树。
struct BrowserControlAccessibilityTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlAccessibilityTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlAccessibilityTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlAccessibility".into(),
            description: Some(
                "Get the Accessibility Tree of a tab in the user's real browser. Use it to understand page structure and locate elements; often easier for AI than a DOM snapshot."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Target tab ID" }
                },
                "required": ["tab_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let r = service
                .send_command("accessibility", json!({ "tabId": tab_id }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(r, "已获取可访问性树")))
        })
    }
}

/// 网络请求捕获。
struct BrowserControlNetworkCaptureTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlNetworkCaptureTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlNetworkCaptureTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlNetworkCapture".into(),
            description: Some(
                "Start or fetch network request capture in the user's real browser. sub=start begins capture, sub=get returns captured requests. Use it to analyze page API calls and monitor network activity."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Target tab ID" },
                    "sub": { "type": "string", "enum": ["start", "get"], "description": "Operation: start to begin capture, get to fetch captured requests" }
                },
                "required": ["tab_id", "sub"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = arguments["tab_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("tab_id is required"))?;
            let sub = arguments["sub"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("sub is required"))?
                .to_string();
            let r = service
                .send_command("network-capture", json!({ "tabId": tab_id, "sub": sub }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(
                r,
                &format!("网络捕获 {sub} 完成"),
            )))
        })
    }
}

/// 关闭浏览器窗口。
struct BrowserControlCloseWindowTool {
    service: Arc<BrowserControlService>,
}

impl BrowserControlCloseWindowTool {
    fn new(service: Arc<BrowserControlService>) -> Self {
        Self { service }
    }
}

impl AgentTool for BrowserControlCloseWindowTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BrowserControlCloseWindow".into(),
            description: Some("Close the given window in the user's real browser. Use with care: closes all tabs in that window.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "description": "ID of the browser window to close" }
                },
                "required": ["window_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "browser".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let window_id = arguments["window_id"]
                .as_i64()
                .ok_or_else(|| ToolFailure::message("window_id is required"))?;
            let r = service
                .send_command("close-window", json!({ "windowId": window_id }))
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(result_from_daemon(
                r,
                &format!("已关闭窗口: {window_id}"),
            )))
        })
    }
}

#[cfg(test)]
#[path = "browser_control_tools_tests.rs"]
mod tests;
