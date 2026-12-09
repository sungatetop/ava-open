//! 图片查看工具：`ViewImage`。
//!
//! 模型指定一个
//! 本地图片路径，图片经 magic bytes 校验后以**标准图片块**
//! `{type:"image", source:{type:"base64", media_type, data}}` 返回；引擎
//! `tool_result_media` 据此提取 data URL 进多模态输入，主模型用自己的视觉能力
//! 直接看图（区别于 `AnalyzeImage` 的外部视觉模型单轮转述）。
//!
//! 设计要点（输入防线）：
//! - 格式校验用 **magic bytes 而非扩展名**（扩展名可伪造），非图片字节直接拒绝，
//!   防止任意文件内容借道进入上下文；
//! - 原始字节上限 `MAX_VIEW_IMAGE_BYTES`，防超大文件 base64 撑爆 API 请求；
//! - 路径支持绝对路径（任意路径，不绑定工作空间，对齐 `AnalyzeImage` 约定）。
//!
//! **可用性门控**：仅当会话模型具备视觉能力（`provider.capabilities(model).vision`）
//! 时才注册（见 ava-server sessions.rs），纯文本模型 schema 不可见。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查，执行体
//! 收口为 `run_view_image` 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::path::Path;

use base64::Engine as _;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// 读取的原始字节上限（20MB）。
///
/// 防 base64（×4/3 膨胀）撑爆 API 请求体；按 5MB base64 硬限口径折算，
/// 本地/自建端点适当放宽。图片块回传类工具（如 `comfy_run_workflow`）复用此上限。
pub const MAX_VIEW_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// 图片查看工具：让视觉模型直接查看本地图片（图片块进入会话上下文）。
#[derive(Default)]
pub struct ViewImageTool;

impl ViewImageTool {
    /// 构造图片查看工具。
    pub fn new() -> Self {
        Self
    }
}

impl AgentTool for ViewImageTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "ViewImage".into(),
            description: Some(
                "View a local image file: the image is attached to the conversation so you can \
                 see it directly with your vision capability. Provide the absolute or relative \
                 path to the image (png/jpeg/gif/webp/bmp). Use this to inspect screenshots, \
                 generated images, diagrams, or error dialogs."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the image file (absolute path, or relative to cwd)"
                    }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读图片查看，低风险、免审批。
        ToolMetadata::low("vision")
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
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_view_image(arguments).map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// ViewImage 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_view_image(arguments: Value) -> Result<Value, String> {
    let path = arguments["path"].as_str().ok_or("ViewImage: missing path")?;
    let (mime, bytes) = read_image_capped(Path::new(path), MAX_VIEW_IMAGE_BYTES)?;
    tracing::debug!(path, size = bytes.len(), "ViewImage: image attached to context");
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(json!({
        "type": "image",
        "source": { "type": "base64", "media_type": mime, "data": b64 }
    }))
}

/// 读取图片并校验，返回 `(mime, 字节)`。
///
/// 上限内读取；magic bytes 嗅探格式，无法识别（含伪造扩展名的非图片）即拒绝。
/// 图片块回传类工具（如 `comfy_run_workflow`）复用，保证防线一致。
pub fn read_image_capped(
    path: &Path,
    max_bytes: usize,
) -> Result<(&'static str, Vec<u8>), String> {
    let display = path.display().to_string();
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("ViewImage: 无法读取图片 {display}: {e}"))?;
    if meta.is_dir() {
        return Err(format!("ViewImage: {display} 是目录，不是图片文件"));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "ViewImage: 图片过大（{} 字节，上限 {max_bytes} 字节），请压缩或缩小后重试",
            meta.len()
        ));
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("ViewImage: 读取图片 {display} 失败: {e}"))?;
    let mime = sniff_image_mime(&bytes).ok_or_else(|| {
        format!("ViewImage: {display} 不是受支持的图片格式（支持 png/jpeg/gif/webp/bmp）")
    })?;
    Ok((mime, bytes))
}

/// 按 magic bytes 嗅探图片 MIME 类型，无法识别返回 `None`。
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        // PNG: 89 50 4E 47 0D 0A 1A 0A
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        // JPEG: FF D8 FF
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        // GIF: "GIF87a" / "GIF89a"
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        // BMP: "BM"
        [b'B', b'M', ..] => Some("image/bmp"),
        // WebP: "RIFF" + 4 字节长度 + "WEBP"
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
#[path = "view_image_tests.rs"]
mod tests;
