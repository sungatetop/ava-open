//! `Present` 工具 — 把既有文件显式宣告为最终交付物（借鉴 dsh `dsh-tool-present`）。
//!
//! 只记录坐标（路径 + 描述），不复制文件内容、不进模型请求：用户打开的是
//! 现文件。逐个校验路径：不得逃逸工作空间、目标必须存在且为常规文件；
//! 每次 1..=4 个。宣告本身只读（低风险、免审批），真实交付语义由
//! server 侧 sink 在工具成功后广播 `deliverables_presented` 事件完成。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolPresentation, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::{arg_str, finalize};
use crate::workspace::{Resolved, Workspace};

/// 每次宣告的文件数上限（dsh 推荐值做硬限制）。
const MAX_FILES: usize = 4;

/// 显式交付工具（绑定工作空间，只读）。
#[derive(Clone)]
pub struct Present {
    workspace: Arc<Workspace>,
}

impl Present {
    /// 构造交付工具。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for Present {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "Present".into(),
            description: Some(
                "Declare existing files as final deliverables for the user. \
                 Use it when the user needs a separate file, especially Office documents, \
                 spreadsheets, and slide decks; prefer your final response when that suffices. \
                 The user opens the current files; their contents are not copied."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "files": {
                        "type": "array",
                        "description": "Usually the 1-2 most important deliverables; at most 4 per call.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {
                                    "type": "string",
                                    "description": "Path of an existing regular file. Relative paths use the session working directory."
                                },
                                "description": {
                                    "type": "string",
                                    "description": "Brief description for the user."
                                }
                            },
                            "required": ["path"]
                        }
                    }
                },
                "required": ["files"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "file".into(),
        }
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
            let files = run_present(&workspace, &arguments).map_err(ToolFailure::message)?;
            // presentation 声明（S7）：交付坐标自带宣告，宿主按声明广播
            // `deliverables_presented`（turn_uuid 信封由宿主补齐）。
            Ok(finalize(json!({ "files": files }))
                .with_presentation(vec![ToolPresentation::Deliverables { files }]))
        })
    }
}

/// Present 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_present(workspace: &Workspace, args: &Value) -> Result<Vec<Value>, String> {
    let entries = args
        .get("files")
        .and_then(Value::as_array)
        .ok_or("present requires a `files` array")?;
    if entries.is_empty() || entries.len() > MAX_FILES {
        return Err(format!("present accepts 1 to {MAX_FILES} files"));
    }
    let mut files = Vec::with_capacity(entries.len());
    for (i, entry) in entries.iter().enumerate() {
        let path = entry
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or(format!("files[{i}].path: must be a non-empty string"))?;
        let Resolved::Within { abs, rel } = workspace.resolve(path) else {
            return Err(format!("Cannot present {path}: path escapes the workspace"));
        };
        let meta = std::fs::symlink_metadata(&abs)
            .map_err(|_| format!("Cannot present {path}: file not found. Check the path, create the file if needed, and retry."))?;
        if meta.is_dir() {
            return Err(format!("Cannot present {path}: not a regular file"));
        }
        let mut file = json!({ "path": abs.to_string_lossy(), "display": rel });
        if let Ok(desc) = arg_str(entry, "description", "Present") {
            file["description"] = json!(desc);
        }
        files.push(file);
    }
    Ok(files)
}

#[cfg(test)]
#[path = "present_tests.rs"]
mod tests;
