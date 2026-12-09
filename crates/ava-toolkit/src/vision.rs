//! 图片分析工具：`AnalyzeImage`。
//!
//! 设计要点：接收 `image_path` + `prompt`，
//! 读取本地图片为 base64 data URL，构造一条含图片附件的多模态用户消息，调用会话
//! Provider 发起**单轮**多模态请求，返回 `{ analysis }`。
//!
//! 与委派工具（`computer_use_agent` / `builtin_browser_agent`）不同，本工具不实例化
//! 独立引擎，而是直接复用会话 Provider 发起一次请求，轻量且不引入子智能体循环
//! （对齐 `web::FetchUrlTool` 携带 `(Provider, model)` 发起 LLM 请求的模式）。
//!
//! `image_path` 统一使用**绝对路径**，支持任意路径（不绑定工作空间）。
//!
//! **可用性门控**：仅当当前会话模型具备视觉能力（`provider.capabilities(model).vision`）
//! 时才注册本工具；纯文本模型下不注册，避免向不支持多模态的模型发送图片。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查，执行体
//! 收口为 `run_analyze` 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::provider::Provider;
use ava_providers::types::{
    ContentBlock, InputContentBlock, InputMessage, MessageRequest, Role, ToolCall, ToolDefinition,
};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// 图片分析工具：让视觉模型分析本地图片并回答问题。
pub struct AnalyzeImageTool {
    /// 会话 Provider（与主引擎共享模型接入）。
    provider: Arc<dyn Provider>,
    /// 模型名（继承会话默认模型，用于发起多模态请求）。
    model: String,
}

impl AnalyzeImageTool {
    /// 构造图片分析工具。
    pub fn new(provider: Arc<dyn Provider>, model: impl Into<String>) -> Self {
        Self {
            provider,
            model: model.into(),
        }
    }
}

impl AgentTool for AnalyzeImageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "AnalyzeImage".into(),
            description: Some(
                "Analyze a local image file and answer questions about it using a vision-capable \
                 LLM. Provide the absolute path to the image and a prompt describing what to \
                 analyze."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "image_path": {
                        "type": "string",
                        "description": "Absolute path to the image file (any path is supported)"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "The question or instruction about the image"
                    }
                },
                "required": ["image_path", "prompt"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读图片分析，低风险、免审批。
        ToolMetadata::low("vision")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let provider = Arc::clone(&self.provider);
        let model = self.model.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_analyze(provider, model, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// AnalyzeImage 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_analyze(
    provider: Arc<dyn Provider>,
    model: String,
    arguments: Value,
) -> Result<Value, String> {
    let image_path = arguments["image_path"]
        .as_str()
        .ok_or("AnalyzeImage: missing image_path")?;
    let prompt = arguments["prompt"]
        .as_str()
        .ok_or("AnalyzeImage: missing prompt")?;

    // 统一使用绝对路径，支持任意路径（不绑定工作空间）。
    let final_path = Path::new(image_path);
    let bytes = std::fs::read(final_path)
        .map_err(|e| format!("AnalyzeImage: 读取图片 {} 失败: {e}", final_path.display()))?;
    let mime = mime_for_path(final_path);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let data_url = format!("data:{mime};base64,{b64}");

    // 构造单轮多模态用户消息：文本 prompt + 图片附件。
    let message = InputMessage {
        role: Role::User,
        content: vec![
            InputContentBlock::Text { text: prompt.to_string() },
            InputContentBlock::Image { image_url: data_url },
        ],
    };
    let request = MessageRequest {
        model,
        max_tokens: 1024,
        messages: vec![message],
        system: None,
        tools: None,
        tool_choice: None,
        stream: false,
        stream_usage: true,
        temperature: None,
        thinking: None,
        reasoning_effort: None,
        reasoning_efforts: None,
        response_format: None,
        ..MessageRequest::default()
    };

    let response = provider
        .send_message(&request, /*on_retry*/ None)
        .await
        .map_err(|e| format!("AnalyzeImage: 多模态分析失败: {e}"))?;

    // 拼接所有文本块作为分析结果。
    let analysis = response
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    Ok(json!({ "analysis": analysis }))
}

/// 根据文件扩展名推断 MIME 类型（默认 `image/png`）。
fn mime_for_path(path: &Path) -> String {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg".to_string(),
        Some("gif") => "image/gif".to_string(),
        Some("webp") => "image/webp".to_string(),
        Some("bmp") => "image/bmp".to_string(),
        _ => "image/png".to_string(),
    }
}

#[cfg(test)]
#[path = "vision_tests.rs"]
mod tests;
