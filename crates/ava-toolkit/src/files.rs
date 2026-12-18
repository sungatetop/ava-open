//! 文件工具：ReadFile / WriteFile / EditFile / ListDir。
//!
//! ReadFile 返回带行号的分页内容，大文件窗口化；只做 UTF-8 文本直读，不做
//! 文档格式转换（二进制/文档内容由模型自选工具或写代码处理）。
//! 读取类工具（ReadFile / ListDir）不受工作区限制——绝对路径任意可达（上传
//! 附件落系统缓存目录，工作区之外）；写工具（WriteFile / EditFile）仍经
//! `Workspace` 校验、逃逸即拒绝，且为高风险（需审批）。
//!
//! 四者均为原生 [`AgentTool`]（read/write/edit 为 T1、ListDir 为 T2 批次，
//! 设计 `docs/ava-harness/design/ava-harness-tool-registration-alignment.md` §5.8）：
//! `execute` 接收取消令牌与进度回调；`content` 保持 `Value::to_string()`，
//! `details` 为结构化结果，写工具附带 `diff` 字段。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::{arg_str, finalize};
use crate::workspace::{Resolved, Workspace};

const DEFAULT_MAX_LINES: usize = 2000;
const MAX_LINE_CHARS: usize = 500;

/// 按字符边界安全截断到不超过 `max` 字节：多字节字符横跨边界时向前回退，
/// 避免 `&text[..max]` 字节切片 panic（run 内 panic 会 unwind 整个会话任务）。
fn truncate_at_char_boundary(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

// ---- ReadFile -------------------------------------------------------------

#[derive(Clone)]
pub struct ReadFile {
    workspace: Arc<Workspace>,
}

impl ReadFile {
    /// 构造只读文件工具（绑定工作空间）。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for ReadFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ReadFile".into(),
            description: Some(
                "Read a text file, returning numbered lines ('   12\\ttext') so code can be \
                 referenced as path:line. Large files are windowed: pass start_line to continue. \
                 Accepts any absolute path (e.g. uploaded attachments in the uploads data \
                 directory), not just workspace-relative ones. Plain UTF-8 text only; for \
                 binary/document formats, pick a suitable tool or write code. Read-only."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path: workspace-relative, or any absolute path." },
                    "start_line": { "type": "integer", "description": "First line, 1-based (default 1)." },
                    "max_lines": { "type": "integer", "description": "How many lines (default 2000)." }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("file")
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        Box::pin(async move {
            let path = arg_str(&arguments, "path", "ReadFile")?;
            let start = arguments.get("start_line").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let max_lines = arguments
                .get("max_lines")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_MAX_LINES as u64)
                .max(1) as usize;
            let max_lines = max_lines.min(DEFAULT_MAX_LINES);

            // 读取类工具不受工作区限制：绝对路径任意位置可达（上传附件落系统
            // 缓存目录，工作区之外），相对路径仍相对主根。只做 UTF-8 文本直读，
            // 不做文档格式转换——二进制/文档内容由模型自选工具或写代码处理。
            let (abs, display) = workspace.resolve_any(path);
            // 失败必须走 Err(ToolFailure)：走 Ok({"error": …}) 时 harness 会判
            // is_error=false，UI 上把失败步骤渲染成成功（C-5），模型也拿不到错误标记。
            if !abs.is_file() {
                return Err(ToolFailure::message(format!("not a file: {path}")));
            }

            let content = match std::fs::read_to_string(&abs) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    return Err(ToolFailure::message("file is not valid UTF-8 text"));
                }
                Err(e) => return Err(ToolFailure::message(format!("read failed: {e}"))),
            };
            let lines: Vec<&str> = content.lines().collect();
            let total = lines.len();
            let mut selected: Vec<String> = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                let lineno = i + 1;
                if lineno < start || selected.len() >= max_lines {
                    continue;
                }
                let mut text = line.trim_end_matches('\n');
                if text.len() > MAX_LINE_CHARS {
                    // 多字节字符（如中文）可能横跨字节边界，直接字节切片会
                    // panic；panic 会 unwind 整个会话 run（忙碌态泄漏），必须
                    // 按字符边界回退截断。
                    text = truncate_at_char_boundary(text, MAX_LINE_CHARS);
                    selected.push(format!("{lineno:>6}\t{text}… (line truncated)"));
                } else {
                    selected.push(format!("{lineno:>6}\t{text}"));
                }
            }
            let end = if selected.is_empty() {
                start.saturating_sub(1)
            } else {
                start + selected.len() - 1
            };
            let mut result = json!({
                "path": display,
                "start_line": start,
                "end_line": end,
                "total_lines": total,
                "content": selected.join("\n"),
            });
            if end < total {
                result["note"] = json!(format!(
                    "showing lines {start}-{end} of {total}; call again with start_line={} to continue",
                    end + 1
                ));
            }
            Ok(finalize(result))
        })
    }
}

// ---- WriteFile ------------------------------------------------------------

#[derive(Clone)]
pub struct WriteFile {
    workspace: Arc<Workspace>,
}

impl WriteFile {
    /// 构造写入工具（绑定工作空间，高风险需审批）。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for WriteFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "WriteFile".into(),
            description: Some("Write a file, creating or overwriting it. High-risk (needs approval).".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("file")
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        Box::pin(async move {
            let path = arg_str(&arguments, "path", "WriteFile")?;
            let content = arg_str(&arguments, "content", "WriteFile")?;
            let Resolved::Within { abs, rel } = workspace.resolve(path) else {
                return Err(ToolFailure::message("path escapes the workspace"));
            };
            // diff 详情：before 为旧文件内容
            //（新建为 null）。
            let before = std::fs::read_to_string(&abs).ok();
            if let Some(parent) = abs.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| ToolFailure::message(format!("mkdir failed: {e}")))?;
            }
            std::fs::write(&abs, content)
                .map_err(|e| ToolFailure::message(format!("write failed: {e}")))?;
            Ok(finalize(json!({
                "path": rel,
                "written": true,
                "diff": { "before": before, "after": content },
            })))
        })
    }
}

// ---- EditFile -------------------------------------------------------------

#[derive(Clone)]
pub struct EditFile {
    workspace: Arc<Workspace>,
}

impl EditFile {
    /// 构造编辑工具（绑定工作空间，高风险需审批）。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for EditFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "EditFile".into(),
            description: Some("Replace an exact string in a file. High-risk (needs approval).".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("file")
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        Box::pin(async move {
            let path = arg_str(&arguments, "path", "EditFile")?;
            let old = arg_str(&arguments, "old_string", "EditFile")?;
            let new = arg_str(&arguments, "new_string", "EditFile")?;
            let Resolved::Within { abs, rel } = workspace.resolve(path) else {
                return Err(ToolFailure::message("path escapes the workspace"));
            };
            let content =
                std::fs::read_to_string(&abs).map_err(|e| ToolFailure::message(format!("read failed: {e}")))?;
            if !content.contains(old) {
                return Err(ToolFailure::message("old_string not found"));
            }
            let updated = content.replacen(old, new, 1);
            std::fs::write(&abs, &updated)
                .map_err(|e| ToolFailure::message(format!("write failed: {e}")))?;
            Ok(finalize(json!({
                "path": rel,
                "edited": true,
                "diff": { "old": old, "new": new },
            })))
        })
    }
}

// ---- ListDir ---------------------------------------------------------------

#[derive(Clone)]
pub struct ListDir {
    workspace: Arc<Workspace>,
}

impl ListDir {
    /// 构造目录列表工具（绑定工作空间）。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for ListDir {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListDir".into(),
            description: Some("List files/directories in a directory. Read-only.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory: workspace-relative, or any absolute path (default '.')." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("file")
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        Box::pin(async move {
            let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
            // 读取类工具不受工作区限制（对齐 ReadFile）。
            let (abs, _) = workspace.resolve_any(path);
            let mut entries: Vec<Value> = Vec::new();
            let read_dir =
                std::fs::read_dir(&abs).map_err(|e| ToolFailure::message(format!("read_dir failed: {e}")))?;
            for entry in read_dir {
                let entry = entry.map_err(|e| ToolFailure::message(format!("read_dir entry failed: {e}")))?;
                let ftype =
                    entry.file_type().map_err(|e| ToolFailure::message(format!("file_type failed: {e}")))?;
                entries.push(json!({
                    "name": entry.file_name().to_string_lossy(),
                    "is_dir": ftype.is_dir(),
                }));
            }
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(finalize(json!({ "entries": entries })))
        })
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
