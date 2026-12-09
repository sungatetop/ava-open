//! PDF 工具：PdfGetInfo / PdfRead / PdfToMarkdown。
//!
//! 底层解析引擎为 Firecrawl `pdf-inspector`
//! （MIT，纯 Rust）：一个库同时覆盖 PDF 类型检测、文本提取、版面/阅读顺序、
//! 表格检测与 Markdown 转换
//!
//! 本模块是**通用工具，不绑定工作空间**：路径一律使用绝对路径，不做工作空间
//! 逃逸校验（由调用方/权限层负责授权）。
//!
//! 本模块默认不启用页面渲染（`render-pdfium`）与 OCR（`ocr-oar`）feature，
//! 保持轻量文本路径；`pdf_read_page_for_goal`（渲染页交给视觉模型）与
//! `pdf_export_pages`（导出 PNG）作为后续可选能力，需单独评估启用渲染 feature。
//!
//! 解析是 CPU 密集操作，统一经 `tokio::task::spawn_blocking` 执行，避免阻塞异步运行时。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查（spawn_blocking
//! 不响应中途取消），执行体收口为 `run_*` 自由函数（错误保持 `String`，统一
//! `map_err(ToolFailure::message)`）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::native::finalize;

/// 单次文本提取的字符上限（200k 截断，避免超长输出撑爆上下文）。
const MAX_EXTRACT_CHARS: usize = 200_000;

/// 供附件输入组装复用：提取 PDF 纯文本（200k 字符截断）。
///
/// CPU 密集操作，调用方处于异步上下文时自行 `spawn_blocking`；附件组装路径
/// 与既有 `std::fs::read` 同步读盘同型，保持同步签名。
pub fn pdf_extract_text(path: &Path) -> Result<String, String> {
    PdfService::extract_text(path)
}

/// 返回内置 PDF 工具（通用工具，不绑定工作空间）。
pub fn pdf_tools() -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(PdfGetInfoTool),
        Arc::new(PdfReadTool),
        Arc::new(PdfToMarkdownTool),
    ]
}

/// 底层 PDF 解析封装：统一入口 + 错误归一化。
#[derive(Clone)]
struct PdfService;

impl PdfService {
    /// 解析 PDF 为 Markdown（Full 模式：检测 + 提取 + 转换）。
    fn process_markdown(path: &Path) -> Result<pdf_inspector::PdfProcessResult, String> {
        pdf_inspector::process_pdf(path).map_err(pdf_err)
    }

    /// 仅检测（快速，不提取文本/生成 markdown）。
    fn detect(path: &Path) -> Result<pdf_inspector::PdfProcessResult, String> {
        pdf_inspector::detect_pdf(path).map_err(pdf_err)
    }

    /// 提取纯文本（文本版 PDF 快速路径）。
    fn extract_text(path: &Path) -> Result<String, String> {
        let text = pdf_inspector::extract_text(path).map_err(pdf_err)?;
        Ok(truncate(&text, MAX_EXTRACT_CHARS))
    }

    /// 提取指定页（1 起始）的 Markdown。
    fn extract_page_markdown(path: &Path, page: u32) -> Result<String, String> {
        let result = pdf_inspector::extract_pages_markdown(path, Some(&[page])).map_err(pdf_err)?;
        let md = result
            .pages
            .into_iter()
            .map(|p| p.markdown)
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(truncate(&md, MAX_EXTRACT_CHARS))
    }
}

/// 将 `PdfType` 映射为可序列化的字符串标签。
fn pdf_type_str(t: pdf_inspector::PdfType) -> &'static str {
    use pdf_inspector::PdfType::*;
    match t {
        TextBased => "text_based",
        Scanned => "scanned",
        ImageBased => "image_based",
        Mixed => "mixed",
    }
}

/// 归一化 `pdf-inspector` 错误为工具可读字符串。
fn pdf_err(e: pdf_inspector::PdfError) -> String {
    format!("pdf 解析失败: {e}")
}

/// 按字符数截断字符串。
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("\n…[已截断]");
        out
    }
}

/// 校验路径为绝对路径并返回 `PathBuf`（非绝对/空则报错）。
fn resolve_abs(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if !p.is_absolute() {
        return Err(format!("路径必须是绝对路径: {path}"));
    }
    Ok(p)
}

// ---- PdfGetInfo ----------------------------------------------------------

/// `PdfGetInfo`：获取 PDF 元数据、类型与页数。
pub struct PdfGetInfoTool;

impl PdfGetInfoTool {
    /// 构造只读信息工具。
    pub fn new() -> Self {
        Self
    }
}

impl Default for PdfGetInfoTool {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentTool for PdfGetInfoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "PdfGetInfo".into(),
            description: Some(
                "Get metadata, page count, and type classification of a PDF file. Detects \
                 whether it is text-based, scanned, image-based, or mixed, with a confidence \
                 score and which pages need OCR. Read-only. Path must be absolute."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Absolute path to the PDF file."
                    }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("pdf")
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
            let value = run_get_info(arguments).await.map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// PdfGetInfo 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_get_info(arguments: Value) -> Result<Value, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("PdfGetInfo: missing path")?;
    let abs = resolve_abs(path)?;
    let path_str = abs.to_string_lossy().to_string();
    let info = tokio::task::spawn_blocking(move || PdfService::detect(&abs))
        .await
        .map_err(|e| format!("PdfGetInfo: 解析任务失败: {e}"))??;
    let pdf_type = pdf_type_str(info.pdf_type);
    Ok(json!({
        "path": path_str,
        "page_count": info.page_count,
        "pdf_type": pdf_type,
        "confidence": info.confidence,
        "title": info.title,
        "pages_needing_ocr": info.pages_needing_ocr,
        "has_encoding_issues": info.has_encoding_issues,
    }))
}

// ---- PdfRead --------------------------------------------------------------

/// `PdfRead`：读取 PDF 内容（纯文本或 Markdown）。
pub struct PdfReadTool;

impl PdfReadTool {
    /// 构造只读读取工具。
    pub fn new() -> Self {
        Self
    }
}

impl Default for PdfReadTool {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentTool for PdfReadTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "PdfRead".into(),
            description: Some(
                "Read the content of a PDF file as plain text or Markdown. Optionally restrict \
                 to specific 1-based page numbers. Returns the extracted content (truncated to \
                 200k chars). Read-only. Path must be absolute."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Absolute path to the PDF file."
                    },
                    "pages": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Optional 1-based page numbers to read (default: all pages)."
                    },
                    "as_markdown": {
                        "type": "boolean",
                        "description": "Return Markdown instead of plain text (default false)."
                    }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("pdf")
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
            let value = run_read(arguments).await.map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// PdfRead 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_read(arguments: Value) -> Result<Value, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("PdfRead: missing path")?;
    let abs = resolve_abs(path)?;
    let as_markdown = arguments
        .get("as_markdown")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pages: Option<Vec<u32>> = arguments
        .get("pages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .map(|n| n as u32)
                .collect()
        })
        .filter(|v: &Vec<u32>| !v.is_empty());

    let path_str = abs.to_string_lossy().to_string();
    let content = tokio::task::spawn_blocking(move || {
        if let Some(pages) = pages {
            // 指定页：逐页提取 Markdown 后拼接。
            let mut parts = Vec::new();
            for p in pages {
                let md = PdfService::extract_page_markdown(&abs, p)?;
                parts.push(md);
            }
            Ok(parts.join("\n\n"))
        } else if as_markdown {
            PdfService::process_markdown(&abs).map(|r| r.markdown.unwrap_or_default())
        } else {
            PdfService::extract_text(&abs)
        }
    })
    .await
    .map_err(|e| format!("PdfRead: 解析任务失败: {e}"))??;

    Ok(json!({
        "content": content,
        "mode": if as_markdown { "markdown" } else { "text" },
        "path": path_str,
    }))
}

// ---- PdfToMarkdown -------------------------------------------------------

/// `PdfToMarkdown`：将 PDF 转换为 Markdown（可输出到文件）。
pub struct PdfToMarkdownTool;

impl PdfToMarkdownTool {
    /// 构造 Markdown 转换工具。
    pub fn new() -> Self {
        Self
    }
}

impl Default for PdfToMarkdownTool {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentTool for PdfToMarkdownTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "PdfToMarkdown".into(),
            description: Some(
                "Convert a PDF file to Markdown, preserving headings, lists, code blocks, and \
                 tables where possible. Returns the Markdown string, or writes it to an output \
                 file if one is given. Read-only unless an output file is provided. Paths must \
                 be absolute."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Absolute path to the PDF file."
                    },
                    "output": {
                        "type": "string",
                        "description": "Optional absolute path to write the Markdown output to."
                    }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 可能写文件，统一按写入风险需审批；纯返回字符串时也保持该级别（更安全）。
        ToolMetadata::write("pdf")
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
            let value = run_to_markdown(arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// PdfToMarkdown 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_to_markdown(arguments: Value) -> Result<Value, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("PdfToMarkdown: missing path")?;
    let abs = resolve_abs(path)?;

    let result = tokio::task::spawn_blocking(move || PdfService::process_markdown(&abs))
        .await
        .map_err(|e| format!("PdfToMarkdown: 解析任务失败: {e}"))??;

    let markdown = result.markdown.clone().unwrap_or_default();
    let pdf_type = pdf_type_str(result.pdf_type);

    // 若指定输出文件，写入绝对路径。
    let saved_path = match arguments.get("output").and_then(Value::as_str) {
        Some(output) => {
            let out_abs = resolve_abs(output)?;
            std::fs::write(&out_abs, &markdown)
                .map_err(|e| format!("PdfToMarkdown: 写入输出文件失败: {e}"))?;
            Some(out_abs.to_string_lossy().to_string())
        }
        None => None,
    };

    Ok(json!({
        "markdown": markdown,
        "saved_path": saved_path,
        "pdf_type": pdf_type,
        "confidence": result.confidence,
        "page_count": result.page_count,
    }))
}

#[cfg(test)]
#[path = "pdf_tests.rs"]
mod tests;
