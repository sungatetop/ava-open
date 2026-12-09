//! WebFetch 工具：抓取 URL 并转为可读文本，默认直接返回有界正文。
//!
//! 对齐 claude-code WebFetch 的「抓取即返回」路径：归一化正文经
//! [`crate::spill_policy`] 有界化（Head + spill 引用化）后直接交给
//! 主循环模型阅读，不做内嵌 LLM 摘要——避免每次抓取附加一整轮 LLM 推理
//! （思考型模型下单次可达 10~60s）。LLM 提取改为显式 opt-in（`extract: true`），
//! 仅在模型主动要求时执行，并加独立短超时 + 取消竞速；失败/超时/取消一律回退
//! 有界正文，保证总有可用结果。
//!
//! 采用 Ava 工具范式：
//! - 纯 HTTP（reqwest）抓取，伪装浏览器 UA，跨模式（桌面/浏览器）均可用；
//! - 权限：只读网络探索，低风险免审批（`ToolMetadata::low("network")`）。
//!
//! 本模块不依赖 tauri / WebView，与 `WebSearch`（基于 WebView，仅桌面）解耦。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查 + LLM 提取
//! 竞速（HTTP 客户端自带超时），执行体收口为 `run_fetch` 自由函数（错误保持
//! `String`，统一 `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::provider::Provider;
use ava_providers::types::{InputMessage, MessageRequest, ToolCall};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::jobs::SessionId;
use crate::native::finalize;
use crate::retention::TextStrategy;
use crate::spill::{SaveTextSpill, SpillOwner, SpillSource, SpillService};
use crate::spill_policy::{BoundedText, retain_with_spill};

/// 默认抓取超时。
const FETCH_TIMEOUT_SECS: u64 = 20;
/// LLM 提取独立短超时：思考型模型也不会拖垮工具返回，超时回退截断正文。
const EXTRACT_TIMEOUT_SECS: u64 = 20;
/// 返回正文字节预算（≈4K token，主循环模型直接阅读）；超限保留头部、完整
/// 原文落盘 spill 文件供模型重读（见 [`FetchUrlTool::bounded_content`]）。
const MAX_CONTENT_BYTES: usize = 16_000;

/// WebFetch 工具：抓取 URL 并转为可读文本，默认直接返回截断正文。
///
/// `llm` 可选：携带 `(Provider, model)` 支持显式 `extract: true` 的 LLM 提取；
/// 缺失时 `extract` 参数静默忽略（回退正文）。
pub struct FetchUrlTool {
    client: reqwest::Client,
    llm: Option<(Arc<dyn Provider>, String)>,
    // spill 归属会话与服务（装配期注入）：超限完整正文落盘供模型重读；
    // 缺省为纯有界化（无恢复路径）。
    owner: SessionId,
    spill: Option<Arc<SpillService>>,
}

impl FetchUrlTool {
    pub fn new() -> Self {
        Self {
            client: create_search_client(),
            llm: None,
            owner: SessionId::new("default"),
            spill: None,
        }
    }

    /// 注入 LLM 用于显式 opt-in 的提取（provider + 模型名）。
    pub fn with_llm(mut self, provider: Arc<dyn Provider>, model: impl Into<String>) -> Self {
        self.llm = Some((provider, model.into()));
        self
    }

    /// 注入 spill 归属会话（spill 目录按会话归组）。
    pub fn with_owner(mut self, owner: SessionId) -> Self {
        self.owner = owner;
        self
    }

    /// 注入 spill 服务（数据根由装配方注入，如 `<data_dir>/spill`）。
    pub fn with_spill(mut self, spill: Arc<SpillService>) -> Self {
        self.spill = Some(spill);
        self
    }

    /// 结果规范化边界：Head 策略有界化 + spill 引用化（超限完整正文落盘，
    /// 预览拼接省略子句与恢复指引；落盘失败原样回填，见 [`crate::spill_policy`]）。
    fn bounded_content(&self, compact: &str, call_id: &str) -> BoundedText {
        let strategy = TextStrategy::Head { max_bytes: MAX_CONTENT_BYTES };
        match &self.spill {
            Some(service) => {
                let req = SaveTextSpill {
                    owner: SpillOwner { session_id: self.owner.clone() },
                    source: SpillSource::Tool {
                        tool_name: "WebFetch".into(),
                        call_id: call_id.to_string(),
                        label: "content".into(),
                    },
                    suggested_name: "webfetch-content.txt".into(),
                    content: compact.to_string(),
                };
                retain_with_spill(compact, strategy, Some((service, &req)))
            }
            None => retain_with_spill(compact, strategy, None),
        }
    }
}

impl Default for FetchUrlTool {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentTool for FetchUrlTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "WebFetch".into(),
            description: Some(
                "Fetch a URL, convert it into readable text, and return the page content \
                 directly (when over the limit, the beginning is kept and the full text is \
                 saved to a file whose path is included in the result). Read-only network \
                 access. Set extract=true to run an extra LLM extraction pass with prompt \
                 over the page (slower); prefer the default and read the page text yourself."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "format": "uri", "description": "The URL to fetch." },
                    "prompt": { "type": "string", "description": "What to extract/answer from the page. Required when extract is true." },
                    "extract": { "type": "boolean", "description": "Run an LLM extraction pass over the page with prompt (slower). Default false: return the page text directly." }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读网络探索（抓取 URL 转文本），无本地写副作用：低风险免审批，
        // 与 plan 模式只读白名单（SESSION_READONLY_TOOLS 含 WebFetch）语义一致。
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let call_id = call.id.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_fetch(self, cancel, arguments, &call_id)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// WebFetch 执行体（错误保持 `String`，由 execute 统一映射）。
///
/// 默认直接返回有界正文（超限 Head 留存 + spill 引用化）；`extract: true`
/// 时才附加 LLM 提取（短超时 + 取消竞速，失败/超时/取消回退正文）。
async fn run_fetch(
    tool: &FetchUrlTool,
    cancel: CancellationToken,
    arguments: Value,
    call_id: &str,
) -> Result<Value, String> {
    let url = arguments
        .get("url")
        .and_then(Value::as_str)
        .ok_or("WebFetch: missing url")?;
    let extract = arguments
        .get("extract")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prompt = arguments.get("prompt").and_then(Value::as_str);
    if extract && prompt.is_none() {
        return Err("WebFetch: prompt is required when extract is true".to_string());
    }

    let request_url = normalize_fetch_url(url)?;

    let response = tool
        .client
        .get(request_url.clone())
        .send()
        .await
        .map_err(|e| format!("WebFetch: network error: {e}"))?;

    let status = response.status();
    let final_url = response.url().to_string();
    let code = status.as_u16();
    let code_text = status
        .canonical_reason()
        .unwrap_or("Unknown")
        .to_string();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();

    let body = response
        .text()
        .await
        .map_err(|e| format!("WebFetch: failed to read body: {e}"))?;
    let bytes = body.len();
    let normalized = normalize_fetched_content(&body, &content_type);
    let compact = collapse_whitespace(&normalized);
    // 结果规范化边界：Head 留存 + spill 引用化（预览含省略子句与恢复指引）。
    let bounded = tool.bounded_content(&compact, call_id);
    let truncated = bounded.truncated;

    // 默认路径：正文直返（主循环模型自行阅读）。extract=true 才附加 LLM 提取，
    // 失败/超时/取消均回退正文，保证总有可用结果。
    let result = if extract {
        match extract_with_llm(
            &final_url,
            prompt.unwrap_or_default(),
            &bounded.text,
            tool.llm.as_ref(),
            &cancel,
        )
        .await
        {
            Some(text) => format!("Extracted per prompt:\n{text}"),
            None => bounded.text,
        }
    } else {
        bounded.text
    };

    Ok(json!({
        "bytes": bytes,
        "code": code,
        "codeText": code_text,
        "result": result,
        "truncated": truncated,
        "url": final_url
    }))
}

/// LLM 提取（显式 opt-in）：独立短超时 + 取消竞速，超时/失败/取消/空结果返回
/// `None`，由调用方回退截断正文。
async fn extract_with_llm(
    url: &str,
    prompt: &str,
    content: &str,
    llm: Option<&(Arc<dyn Provider>, String)>,
    cancel: &CancellationToken,
) -> Option<String> {
    let (provider, model) = llm?;
    let system_prompt = "You are a precise web content extractor. Given a user's EXTRACTION PROMPT and RAW PAGE CONTENT, extract ONLY information that is directly present in the RAW PAGE CONTENT and relevant to the EXTRACTION PROMPT. Rules:\n1. Be factual and concise — no opinions, analysis, or extrapolation.\n2. Preserve numbers, dates, names, and key phrases exactly as they appear.\n3. If a requested piece of information is not found, explicitly write 'Not found in page content.' for that item.\n4. Structure the output to match the EXTRACTION PROMPT.\n5. Output only the extracted result.";
    let user_prompt = format!(
        "EXTRACTION PROMPT:\n{prompt}\n\nRAW PAGE CONTENT (from URL: {url}):\n{content}\n\nExtracted result:"
    );

    let req = MessageRequest {
        model: model.clone(),
        max_tokens: 2048,
        messages: vec![InputMessage::user_text(user_prompt)],
        system: Some(system_prompt.into()),
        stream: false,
        temperature: Some(0.1),
        ..Default::default()
    };

    let request = async {
        provider
            .send_message(&req, /*on_retry*/ None)
            .await
            .ok()
            .map(|resp| resp.text().trim().to_string())
    };
    tokio::select! {
        _ = cancel.cancelled() => None,
        res = tokio::time::timeout(std::time::Duration::from_secs(EXTRACT_TIMEOUT_SECS), request) => {
            match res {
                Ok(Some(text)) if !text.is_empty() => Some(text),
                Ok(Some(_)) => {
                    tracing::warn!("WebFetch: LLM 提取返回为空，回退正文");
                    None
                }
                Ok(None) => {
                    tracing::warn!("WebFetch: LLM 提取请求失败，回退正文");
                    None
                }
                Err(_) => {
                    tracing::warn!(timeout_secs = EXTRACT_TIMEOUT_SECS, "WebFetch: LLM 提取超时，回退正文");
                    None
                }
            }
        }
    }
}

/// 构造预配置的搜索 HTTP 客户端（伪装 Chrome UA + 20s 超时）。
fn create_search_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// 规范化抓取 URL：非本机 `http://` 自动升级为 `https://`。
fn normalize_fetch_url(url: &str) -> Result<String, String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("WebFetch: invalid URL: {e}"))?;
    if parsed.scheme() == "http" {
        let host = parsed.host_str().unwrap_or_default();
        if host != "localhost" && host != "127.0.0.1" && host != "::1" {
            let mut upgraded = parsed.clone();
            upgraded
                .set_scheme("https")
                .map_err(|_| "WebFetch: failed to upgrade URL to https".to_string())?;
            return Ok(upgraded.to_string());
        }
    }
    Ok(parsed.to_string())
}

/// 按 content-type 归一化抓取内容：HTML 转纯文本，否则 trim。
fn normalize_fetched_content(body: &str, content_type: &str) -> String {
    if content_type.contains("html") {
        html_to_text(body)
    } else {
        body.trim().to_string()
    }
}

/// HTML 转纯文本（手写状态机去标签 + 折叠空白）。
fn html_to_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut previous_was_space = false;

    for ch in html.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            if ch.is_whitespace() {
                if !previous_was_space {
                    text.push(' ');
                    previous_was_space = true;
                }
            } else {
                text.push(ch);
                previous_was_space = false;
            }
        }
    }

    collapse_whitespace(&decode_html_entities(&text))
}

/// 解码常见 HTML 实体。
fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

/// 折叠连续空白为单个空格。
fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
