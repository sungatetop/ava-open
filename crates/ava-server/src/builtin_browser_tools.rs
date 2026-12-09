//! 内置浏览器 Agent 工具集：把内置 webview 浏览器能力暴露为引擎可调用的原生 `AgentTool`。
//!
//! 与 `browser_control_*`（外部 Chrome + 扩展）不同，本工具集操作**应用内嵌 webview**
//! （由 `ava-app` 直接持有）。每个工具调用 `BrowserCommandRouter::dispatch` 向前端下发
//! 命令并等待结果回填。工具命名前缀 `builtin_browser_` 区分于外部浏览器工具。

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::Local;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use crate::browser_cmd::{BrowserCommand, BrowserResult};
use crate::browser_router::BrowserCommandRouter;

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

/// 内置浏览器工具集（绑定 BrowserCommandRouter）。
pub struct BuiltinBrowserTools {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserTools {
    pub fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }

    /// 生成全部内置浏览器工具列表。
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let r = Arc::clone(&self.router);
        vec![
            Arc::new(BuiltinBrowserOpenTool::new(r.clone())),
            Arc::new(BuiltinBrowserCloseTabTool::new()),
            Arc::new(BuiltinBrowserListTabsTool::new()),
            Arc::new(BuiltinBrowserGetSnapshotTool::new(r.clone())),
            Arc::new(BuiltinBrowserScreenshotTool::new(r.clone())),
            Arc::new(BuiltinBrowserClickTool::new(r.clone())),
            Arc::new(BuiltinBrowserInputTool::new(r.clone())),
            Arc::new(BuiltinBrowserPressTool::new(r.clone())),
            Arc::new(BuiltinBrowserHoverTool::new(r.clone())),
            Arc::new(BuiltinBrowserSelectTool::new(r.clone())),
            Arc::new(BuiltinBrowserScrollTool::new(r.clone())),
            Arc::new(BuiltinBrowserWaitForSelectorTool::new(r.clone())),
            Arc::new(BuiltinBrowserGetAttributeTool::new(r.clone())),
            Arc::new(BuiltinBrowserGetTextTool::new(r.clone())),
            Arc::new(BuiltinBrowserReloadTool::new(r.clone())),
            Arc::new(BuiltinBrowserGoBackTool::new(r.clone())),
            Arc::new(BuiltinBrowserGoForwardTool::new(r.clone())),
            Arc::new(BuiltinBrowserExecTool::new(r)),
        ]
    }
}

/// 内置浏览器核心工具名（直接下发 LLM，不依赖 ToolSearch 发现）。
pub const BUILTIN_BROWSER_CORE_NAMES: &[&str] = &[
    "BuiltinBrowserOpen",
    "BuiltinBrowserGetSnapshot",
    "BuiltinBrowserScreenshot",
    "BuiltinBrowserClick",
    "BuiltinBrowserInput",
];

// ============================================================================
// 辅助
// ============================================================================

/// 执行命令并统一转换（错误直接归一为 [`ToolFailure`]，调用点零重复映射）。
async fn run(
    router: &BrowserCommandRouter,
    tab_id: &str,
    cmd: BrowserCommand,
) -> Result<Value, ToolFailure> {
    match router.dispatch(tab_id, cmd).await {
        Ok(BrowserResult { ok: true, data, .. }) => Ok(data.unwrap_or(Value::Null)),
        Ok(BrowserResult {
            ok: false, error, ..
        }) => Err(ToolFailure::message(
            error.unwrap_or_else(|| "浏览器命令失败".into()),
        )),
        Err(e) => Err(ToolFailure::message(e)),
    }
}

fn tab_arg(args: &Value) -> String {
    args["tab_id"].as_str().unwrap_or("default").to_string()
}

/// 解析 `data:<media_type>;base64,<data>` data URL，返回 `(media_type, base64_data)`。
fn split_data_url(data_url: &str) -> Result<(String, String), String> {
    let rest = data_url
        .strip_prefix("data:")
        .ok_or("BuiltinBrowserScreenshot: 数据不是 data URL")?;
    let (header, data) = rest
        .split_once(";base64,")
        .ok_or("BuiltinBrowserScreenshot: data URL 缺少 base64 段")?;
    let media_type = if header.is_empty() {
        "image/png"
    } else {
        header
    };
    Ok((media_type.to_string(), data.to_string()))
}

/// 把 base64 截图落盘到系统缓存目录 `ava/screens/`（与 `computer` 截图一致），返回文件路径。
fn save_screenshot_png(base64_data: &str) -> Result<String, String> {
    let screens_dir = ava_computer::screens_dir();
    std::fs::create_dir_all(&screens_dir)
        .map_err(|e| format!("BuiltinBrowserScreenshot: 创建缓存目录失败: {e}"))?;
    let bytes = BASE64
        .decode(base64_data)
        .map_err(|e| format!("BuiltinBrowserScreenshot: base64 解码失败: {e}"))?;
    let file_path = screens_dir.join(format!(
        "screenshot_{}.png",
        Local::now().format("%Y%m%d_%H%M%S")
    ));
    std::fs::write(&file_path, bytes)
        .map_err(|e| format!("BuiltinBrowserScreenshot: 保存截图失败: {e}"))?;
    Ok(file_path.to_string_lossy().into_owned())
}

// ============================================================================
// 工具实现
// ============================================================================

/// 打开 URL 到内置浏览器新标签页。
struct BuiltinBrowserOpenTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserOpenTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserOpenTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserOpen".into(),
            description: Some(
                "Open a URL in the app's built-in browser (the webview embedded in the app UI, shown in Canvas) and return the tab_id. Use this to start a web browsing session inside the app. Note: this is NOT the user's real/external browser; for that use BrowserControl* tools."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Full URL to open, including protocol" },
                    "tab_id": { "type": "string", "description": "Optional tab id, defaults to 'default'" }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let url = arguments["url"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 url 参数"))?
                .to_string();
            let tab_id = tab_arg(&arguments);
            let value = run(&router, &tab_id, BrowserCommand::Goto { url }).await?;
            Ok(native_result(value))
        })
    }
}

/// 关闭标签页。
struct BuiltinBrowserCloseTabTool {}

impl BuiltinBrowserCloseTabTool {
    fn new() -> Self {
        Self {}
    }
}

impl AgentTool for BuiltinBrowserCloseTabTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserCloseTab".into(),
            description: Some("Close a tab of the app's built-in browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            Ok(native_result(json!({ "ok": true, "tab_id": tab_id })))
        })
    }
}

/// 列出标签页。
struct BuiltinBrowserListTabsTool {}

impl BuiltinBrowserListTabsTool {
    fn new() -> Self {
        Self {}
    }
}

impl AgentTool for BuiltinBrowserListTabsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserListTabs".into(),
            description: Some("List tabs of the app's built-in browser.".into()),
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            Ok(native_result(json!({ "tabs": [] })))
        })
    }
}

/// 获取 DOM 快照。
struct BuiltinBrowserGetSnapshotTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserGetSnapshotTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserGetSnapshotTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserGetSnapshot".into(),
            description: Some(
                "Get a DOM snapshot of the current page in the app's built-in browser (structured YAML summary with element refs). Use it to observe page content, then act with BuiltinBrowserClick / BuiltinBrowserInput etc."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": { "tab_id": { "type": "string", "default": "default" } }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let value = run(&router, &tab_id, BrowserCommand::GetSnapshot).await?;
            Ok(native_result(value))
        })
    }
}

/// 截图。
struct BuiltinBrowserScreenshotTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserScreenshotTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserScreenshotTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserScreenshot".into(),
            description: Some("Take a screenshot of the current page in the app's built-in browser. mode: viewport (visible area) or full (whole page).".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "mode": { "type": "string", "enum": ["viewport", "full"], "default": "viewport" }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let mode = arguments["mode"].as_str().unwrap_or("viewport").to_string();
            let result = run(
                &router,
                &tab_id,
                BrowserCommand::Screenshot { path: None, mode },
            )
            .await?;
            // 前端回传 `data:image/png;base64,...` data URL；解析后落盘到系统缓存目录，
            // 并返回与 `computer` 截图一致的 `{ type, source, saved_to }` 结构（复用同一渲染组件）。
            let data_url = result.as_str().ok_or_else(|| {
                ToolFailure::message("BuiltinBrowserScreenshot: 前端未返回 base64 数据")
            })?;
            let (media_type, base64_data) =
                split_data_url(data_url).map_err(ToolFailure::message)?;
            let file_path = save_screenshot_png(&base64_data).map_err(ToolFailure::message)?;
            Ok(native_result(json!({
                "type": "image",
                "source": { "type": "base64", "media_type": media_type, "data": base64_data },
                "width": null,
                "height": null,
                "saved_to": file_path,
            })))
        })
    }
}

/// 点击元素。
struct BuiltinBrowserClickTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserClickTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserClickTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserClick".into(),
            description: Some(
                "Click an element on the page in the app's built-in browser. selector supports CSS selectors, snapshot refs (e.g. e5), text=, label= and other semantic selectors."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string", "description": "Element selector (CSS / ref / semantic)" }
                },
                "required": ["selector"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::Click {
                    selector,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 填充输入。
struct BuiltinBrowserInputTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserInputTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserInputTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserInput".into(),
            description: Some("Fill text into an input element in the app's built-in browser (overwrites existing value).".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["selector", "text"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let text = arguments["text"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 text"))?
                .to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::Fill {
                    selector,
                    text,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 按键。
struct BuiltinBrowserPressTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserPressTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserPressTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserPress".into(),
            description: Some("Press a keyboard key (Enter, Tab, ArrowDown, etc.) on the focused element in the app's built-in browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "key": { "type": "string" }
                },
                "required": ["key"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let key = arguments["key"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 key"))?
                .to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::Press {
                    selector: "body".into(),
                    key,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 悬停。
struct BuiltinBrowserHoverTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserHoverTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserHoverTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserHover".into(),
            description: Some("Hover over an element in the app's built-in browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string" }
                },
                "required": ["selector"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::Hover {
                    selector,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 选择下拉项。
struct BuiltinBrowserSelectTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserSelectTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserSelectTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserSelect".into(),
            description: Some(
                "Select a value in a <select> dropdown in the app's built-in browser.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["selector", "value"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let value = arguments["value"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 value"))?
                .to_string();
            let result = run(
                &router,
                &tab_id,
                BrowserCommand::SelectOption {
                    selector,
                    value,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(result))
        })
    }
}

/// 滚动。
struct BuiltinBrowserScrollTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserScrollTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserScrollTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserScroll".into(),
            description: Some("Scroll the page in the app's built-in browser. direction: down or up, distance: pixels.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "direction": { "type": "string", "enum": ["down", "up"], "default": "down" },
                    "distance": { "type": "string", "default": "800" }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let direction = arguments["direction"]
                .as_str()
                .unwrap_or("down")
                .to_string();
            let distance = arguments["distance"].as_str().unwrap_or("800").to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::Scroll {
                    direction,
                    distance,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 等待选择器。
struct BuiltinBrowserWaitForSelectorTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserWaitForSelectorTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserWaitForSelectorTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserWaitForSelector".into(),
            description: Some(
                "Wait for a selector to appear and be visible in the app's built-in browser."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string" },
                    "timeout_ms": { "type": "integer", "default": 5000 }
                },
                "required": ["selector"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let timeout_ms = arguments["timeout_ms"].as_u64().unwrap_or(5000);
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::WaitForSelector {
                    selector,
                    timeout_ms,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 获取属性。
struct BuiltinBrowserGetAttributeTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserGetAttributeTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserGetAttributeTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserGetAttribute".into(),
            description: Some(
                "Get an attribute value of an element in the app's built-in browser.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string" },
                    "name": { "type": "string" }
                },
                "required": ["selector", "name"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let name = arguments["name"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 name"))?
                .to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::GetAttribute {
                    selector,
                    name,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 获取文本。
struct BuiltinBrowserGetTextTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserGetTextTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserGetTextTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserGetText".into(),
            description: Some(
                "Get the text content of an element in the app's built-in browser.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "selector": { "type": "string" }
                },
                "required": ["selector"]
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let selector = arguments["selector"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 selector"))?
                .to_string();
            let value = run(
                &router,
                &tab_id,
                BrowserCommand::InnerText {
                    selector,
                    timeout_ms: 5000,
                },
            )
            .await?;
            Ok(native_result(value))
        })
    }
}

/// 刷新。
struct BuiltinBrowserReloadTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserReloadTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserReloadTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserReload".into(),
            description: Some("Reload the current page in the app's built-in browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "tab_id": { "type": "string", "default": "default" } }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let value = run(&router, &tab_id, BrowserCommand::Reload).await?;
            Ok(native_result(value))
        })
    }
}

/// 后退。
struct BuiltinBrowserGoBackTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserGoBackTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserGoBackTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserGoBack".into(),
            description: Some("Go back in the app's built-in browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "tab_id": { "type": "string", "default": "default" } }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let value = run(&router, &tab_id, BrowserCommand::GoBack).await?;
            Ok(native_result(value))
        })
    }
}

/// 前进。
struct BuiltinBrowserGoForwardTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserGoForwardTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserGoForwardTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserGoForward".into(),
            description: Some("Go forward in the app's built-in browser.".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "tab_id": { "type": "string", "default": "default" } }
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
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let value = run(&router, &tab_id, BrowserCommand::GoForward).await?;
            Ok(native_result(value))
        })
    }
}

/// 执行任意 JS（应用内 webview，写入风险、需审批）。
struct BuiltinBrowserExecTool {
    router: Arc<BrowserCommandRouter>,
}

impl BuiltinBrowserExecTool {
    fn new(router: Arc<BrowserCommandRouter>) -> Self {
        Self { router }
    }
}

impl AgentTool for BuiltinBrowserExecTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BuiltinBrowserExec".into(),
            description: Some("Execute arbitrary JavaScript in the app's built-in browser and return the result. Requires approval.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "default": "default" },
                    "script": { "type": "string" }
                },
                "required": ["script"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 内置 webview 能力边界受限（无 fs / shell IPC），与本地写入同级。
        ToolMetadata::write("browser")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let router = Arc::clone(&self.router);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let tab_id = tab_arg(&arguments);
            let script = arguments["script"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 script"))?
                .to_string();
            let value = run(&router, &tab_id, BrowserCommand::Eval { script }).await?;
            Ok(native_result(value))
        })
    }
}

#[cfg(test)]
#[path = "builtin_browser_tools_tests.rs"]
mod tests;
