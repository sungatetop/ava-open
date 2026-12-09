//! 内置浏览器命令模型与结果。
//!
//! 命令为 tagged union，
//! 由 `ava-app`（webview 直接持有方）执行，结果回传 `ava-server` 回填 oneshot。
//! 本模块只定义命令/结果的序列化形态与类型，不涉及执行逻辑。

use serde::{Deserialize, Serialize};

/// 默认动作超时（毫秒）。
const DEFAULT_TIMEOUT_MS: u64 = 5000;

/// 内置浏览器命令。`type` 为 snake_case，与前端 `BrowserCommand` 联合类型一一对应。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserCommand {
    /// 健康检查。
    Ping,

    /// 执行任意 JavaScript。
    Eval {
        script: String,
    },

    // ── Actions（自动等待可见 + 可用）─────────────────────
    Click {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Dblclick {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Hover {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Fill {
        selector: String,
        text: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    TypeText {
        selector: String,
        text: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Press {
        selector: String,
        key: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Check {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Uncheck {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    SelectOption {
        selector: String,
        value: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Focus {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Blur {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    DragAndDrop {
        source: String,
        target: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },

    // ── Queries（自动等待元素存在）────────────────────────
    TextContent {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    InnerHtml {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    InnerText {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    GetAttribute {
        selector: String,
        name: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    InputValue {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    BoundingBox {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },

    // ── State checks（即时，无重试）───────────────────────
    IsVisible {
        selector: String,
    },
    IsChecked {
        selector: String,
    },
    IsDisabled {
        selector: String,
    },
    IsEditable {
        selector: String,
    },

    // ── Bulk queries（无重试，支持零匹配）────────────────
    AllTextContents {
        selector: String,
    },
    AllInnerTexts {
        selector: String,
    },
    Count {
        selector: String,
    },

    // ── Waiting ────────────────────────────────────────────
    WaitForSelector {
        selector: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    WaitForFunction {
        expression: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },

    // ── Page info（无 selector）───────────────────────────
    Title,
    Url,
    Content,
    Goto {
        url: String,
    },
    Reload,
    GoBack,
    GoForward,
    WaitForUrl {
        pattern: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Scroll {
        #[serde(default)]
        direction: String,
        #[serde(default)]
        distance: String,
    },

    // ── Capture ────────────────────────────────────────────
    Screenshot {
        #[serde(default)]
        path: Option<String>,
        #[serde(default = "default_screenshot_mode")]
        mode: String,
    },

    /// 关闭目标标签页（前端移除 tab 后由既有链路销毁 webview 并清理 Canvas artifact）。
    CloseTab,

    // ── Snapshot / Picker / Bridge ────────────────────────
    GetSnapshot,
    SaveSnapshot,
    EnableElementPicker,
    DisableElementPicker,
    InstallNewTabBridge,
}

impl BrowserCommand {
    /// 命令类型名（snake_case，与 serde tag 一致），供链路日志使用。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Ping => "ping",
            Self::Eval { .. } => "eval",
            Self::Click { .. } => "click",
            Self::Dblclick { .. } => "dblclick",
            Self::Hover { .. } => "hover",
            Self::Fill { .. } => "fill",
            Self::TypeText { .. } => "type_text",
            Self::Press { .. } => "press",
            Self::Check { .. } => "check",
            Self::Uncheck { .. } => "uncheck",
            Self::SelectOption { .. } => "select_option",
            Self::Focus { .. } => "focus",
            Self::Blur { .. } => "blur",
            Self::DragAndDrop { .. } => "drag_and_drop",
            Self::TextContent { .. } => "text_content",
            Self::InnerHtml { .. } => "inner_html",
            Self::InnerText { .. } => "inner_text",
            Self::GetAttribute { .. } => "get_attribute",
            Self::InputValue { .. } => "input_value",
            Self::BoundingBox { .. } => "bounding_box",
            Self::IsVisible { .. } => "is_visible",
            Self::IsChecked { .. } => "is_checked",
            Self::IsDisabled { .. } => "is_disabled",
            Self::IsEditable { .. } => "is_editable",
            Self::AllTextContents { .. } => "all_text_contents",
            Self::AllInnerTexts { .. } => "all_inner_texts",
            Self::Count { .. } => "count",
            Self::WaitForSelector { .. } => "wait_for_selector",
            Self::WaitForFunction { .. } => "wait_for_function",
            Self::Title => "title",
            Self::Url => "url",
            Self::Content => "content",
            Self::Goto { .. } => "goto",
            Self::Reload => "reload",
            Self::GoBack => "go_back",
            Self::GoForward => "go_forward",
            Self::WaitForUrl { .. } => "wait_for_url",
            Self::Scroll { .. } => "scroll",
            Self::Screenshot { .. } => "screenshot",
            Self::CloseTab => "close_tab",
            Self::GetSnapshot => "get_snapshot",
            Self::SaveSnapshot => "save_snapshot",
            Self::EnableElementPicker => "enable_element_picker",
            Self::DisableElementPicker => "disable_element_picker",
            Self::InstallNewTabBridge => "install_new_tab_bridge",
        }
    }
}

fn default_screenshot_mode() -> String {
    "viewport".to_string()
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

/// 命令执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl BrowserResult {
    pub fn ok(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(msg.into()),
        }
    }
}

/// 下发给前端的浏览器命令帧（WS `browser_cmd_request`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserDispatch {
    pub request_id: String,
    pub tab_id: String,
    pub cmd: BrowserCommand,
}

/// 前端回传结果的载荷（HTTP `POST /v1/browser/result`）。
#[derive(Debug, Clone, Deserialize)]
pub struct BrowserResultPayload {
    pub request_id: String,
    #[serde(flatten)]
    pub result: BrowserResult,
}

/// 前端上报页面状态事件的载荷（HTTP `POST /v1/browser/event`）。
#[derive(Debug, Clone, Deserialize)]
pub struct BrowserEventPayload {
    pub r#type: String,
    pub payload: serde_json::Value,
}
