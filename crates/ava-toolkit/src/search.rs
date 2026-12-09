//! 搜索工具：grep / glob。
//!
//! grep 跳过构建/依赖目录（node_modules/target/dist 等），
//! 返回 file:line:text。全部路径经 `Workspace` 校验。只读、低风险。
//!
//! 两者均为原生 [`AgentTool`]（T2 原生化，设计 §5.8）：长目录遍历在每层循环内
//! 检查取消令牌，取消时返回**已收集的部分结果**并附 `cancelled: true`；
//! `content` 保持 `Value::to_string()`。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::{arg_str, finalize};
use crate::workspace::{Resolved, Workspace};

/// 默认跳过的重型目录。
const IGNORE_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".venv", "venv", "__pycache__",
    ".next", ".mypy_cache", ".pytest_cache", ".ruff_cache", ".idea",
];

// ---- Grep ------------------------------------------------------------------

#[derive(Clone)]
pub struct Grep {
    workspace: Arc<Workspace>,
}

impl Grep {
    /// 构造内容搜索工具（绑定工作空间）。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for Grep {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Grep".into(),
            description: Some(
                "Search the workspace for a regex pattern, returning file:line:text. \
                 Skips node_modules/build dirs. Read-only."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string", "description": "Subdir (default whole workspace)." },
                    "glob": { "type": "string", "description": "Optional filename filter, e.g. '*.rs'." },
                    "max_results": { "type": "integer", "description": "Max matches (default 100)." }
                },
                "required": ["pattern"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("search")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        let cancel = cancel.clone();
        Box::pin(async move {
            let pattern = arg_str(&arguments, "pattern", "Grep")?;
            let sub = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
            let glob = arguments.get("glob").and_then(Value::as_str);
            let max_results =
                arguments.get("max_results").and_then(Value::as_u64).unwrap_or(100).min(1000) as usize;

            let rx =
                Regex::new(pattern).map_err(|e| ToolFailure::message(format!("invalid regex: {e}")))?;
            let Resolved::Within { abs, .. } = workspace.resolve(sub) else {
                return Ok(finalize(json!({ "error": "path escapes the workspace" })));
            };
            let mut matches: Vec<Value> = Vec::new();
            let cancelled = walk_grep(&abs, &rx, glob, max_results, &mut matches, &cancel)
                .map_err(ToolFailure::message)?;
            let mut result = json!({ "count": matches.len(), "matches": matches });
            if cancelled {
                result["cancelled"] = json!(true);
            }
            Ok(finalize(result))
        })
    }
}

/// 递归遍历并按行匹配；返回 true 表示因取消提前中止（部分结果已写入 `out`）。
fn walk_grep(
    dir: &std::path::Path,
    rx: &Regex,
    glob: Option<&str>,
    max: usize,
    out: &mut Vec<Value>,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    if out.len() >= max {
        return Ok(false);
    }
    if cancel.is_cancelled() {
        return Ok(true);
    }
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir failed: {e}"))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(true);
        }
        let entry = entry.map_err(|e| format!("entry failed: {e}"))?;
        let ftype = entry.file_type().map_err(|e| format!("file_type failed: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if ftype.is_dir() {
            if IGNORE_DIRS.contains(&name.as_str()) {
                continue;
            }
            if walk_grep(&entry.path(), rx, glob, max, out, cancel)? {
                return Ok(true);
            }
        } else if ftype.is_file() {
            if let Some(g) = glob {
                if !wildcard_match(g, &name) {
                    continue;
                }
            }
            if out.len() >= max {
                break;
            }
            if let Ok(content) = std::fs::read_to_string(entry.path()) {
                for (i, line) in content.lines().enumerate() {
                    if rx.is_match(line) {
                        out.push(json!({
                            "file": entry.path().to_string_lossy(),
                            "line": i + 1,
                            "text": line.trim_end().chars().take(300).collect::<String>(),
                        }));
                        if out.len() >= max {
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(false)
}

// ---- Glob ------------------------------------------------------------------

#[derive(Clone)]
pub struct Glob {
    workspace: Arc<Workspace>,
}

impl Glob {
    /// 构造文件名匹配工具（绑定工作空间）。
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }
}

impl AgentTool for Glob {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Glob".into(),
            description: Some("Find files by name pattern in the workspace. Read-only.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern, e.g. '**/*.rs'." },
                    "path": { "type": "string", "description": "Subdir (default whole workspace)." }
                },
                "required": ["pattern"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("search")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        let cancel = cancel.clone();
        Box::pin(async move {
            let pattern = arg_str(&arguments, "pattern", "Glob")?;
            let sub = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
            let Resolved::Within { abs, rel } = workspace.resolve(sub) else {
                return Ok(finalize(json!({ "error": "path escapes the workspace" })));
            };
            let mut results: Vec<String> = Vec::new();
            let cancelled =
                walk_glob(&abs, pattern, &mut results, &cancel).map_err(ToolFailure::message)?;
            let mut result = json!({ "base": rel, "files": results });
            if cancelled {
                result["cancelled"] = json!(true);
            }
            Ok(finalize(result))
        })
    }
}

/// 递归遍历做文件名匹配；返回 true 表示因取消提前中止。
fn walk_glob(
    dir: &std::path::Path,
    pattern: &str,
    out: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    if cancel.is_cancelled() {
        return Ok(true);
    }
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir failed: {e}"))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(true);
        }
        let entry = entry.map_err(|e| format!("entry failed: {e}"))?;
        let ftype = entry.file_type().map_err(|e| format!("file_type failed: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if ftype.is_dir() {
            if IGNORE_DIRS.contains(&name.as_str()) {
                continue;
            }
            if walk_glob(&entry.path(), pattern, out, cancel)? {
                return Ok(true);
            }
        } else if glob_match(pattern, &name) {
            out.push(entry.path().to_string_lossy().to_string());
        }
    }
    Ok(false)
}

/// 简单通配符匹配（`*` 匹配任意、`?` 匹配单字符）。
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let mut rx = String::from("^");
    for c in pattern.chars() {
        match c {
            '*' => rx.push_str(".*"),
            '?' => rx.push('.'),
            _ => rx.push_str(&regex::escape(&c.to_string())),
        }
    }
    rx.push('$');
    Regex::new(&rx).map(|r| r.is_match(name)).unwrap_or(false)
}

/// glob：`**` 递归、`*` 段内任意。
fn glob_match(pattern: &str, name: &str) -> bool {
    if pattern.contains("**") {
        // 简化：`**/*.rs` → 匹配任意层级下以 .rs 结尾。
        let suffix = pattern.split("**").last().unwrap_or("");
        let suffix = suffix.trim_start_matches('/');
        return wildcard_match(suffix, name);
    }
    wildcard_match(pattern, name)
}
