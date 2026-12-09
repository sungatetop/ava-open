//! Worktree 工具：EnterWorktree / ExitWorktree。
//!
//! - `EnterWorktree`：创建（或快速恢复）一个会话级 worktree 并返回其路径与分支。
//! - `ExitWorktree`：`keep` 保留 / `remove` 删除（fail-closed 变更检测）。
//!
//! 工具持有 `Arc<WorktreeManager>`，由业务层从主仓库根构造注入。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use ava_worktree::WorktreeManager;

use crate::native::finalize;

/// EnterWorktree 工具。
pub struct EnterWorktree {
    manager: Arc<WorktreeManager>,
}

impl EnterWorktree {
    pub fn new(manager: Arc<WorktreeManager>) -> Self {
        Self { manager }
    }
}

impl AgentTool for EnterWorktree {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "EnterWorktree".into(),
            description: Some(
                "Create (or resume) a git worktree session on its own branch and return its \
                 path. File/shell operations in this session operate inside the worktree. \
                 Exit with ExitWorktree."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional slug for the worktree (defaults to auto-generated)." },
                    "session_id": { "type": "string", "description": "Session id that owns this worktree." }
                },
                "required": ["session_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("worktree")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let manager = Arc::clone(&self.manager);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_enter_worktree(&manager, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `EnterWorktree` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_enter_worktree(
    manager: &WorktreeManager,
    arguments: &Value,
) -> Result<Value, String> {
    let session_id = arguments
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or("EnterWorktree: missing session_id")?;
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("work");
    let session = manager
        .create_for_session(session_id, name)
        .await
        .map_err(|e| format!("EnterWorktree failed: {e}"))?;
    Ok(json!({
        "worktree_path": session.worktree_path.to_string_lossy(),
        "worktree_name": session.worktree_name,
        "worktree_branch": session.worktree_branch,
        "message": format!("Entered worktree at {}", session.worktree_path.display()),
    }))
}

/// ExitWorktree 工具。
pub struct ExitWorktree {
    manager: Arc<WorktreeManager>,
}

impl ExitWorktree {
    pub fn new(manager: Arc<WorktreeManager>) -> Self {
        Self { manager }
    }
}

impl AgentTool for ExitWorktree {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ExitWorktree".into(),
            description: Some(
                "Exit a worktree session created by EnterWorktree. 'keep' preserves the \
                 worktree and branch on disk; 'remove' deletes both (refuses if there are \
                 uncommitted changes unless discard_changes is true)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["keep", "remove"], "description": "keep or remove." },
                    "worktree_name": { "type": "string", "description": "The worktree slug to exit." },
                    "discard_changes": { "type": "boolean", "description": "Required true when action=remove and there are uncommitted changes." }
                },
                "required": ["action", "worktree_name"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("worktree")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let manager = Arc::clone(&self.manager);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_exit_worktree(&manager, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `ExitWorktree` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_exit_worktree(manager: &WorktreeManager, arguments: &Value) -> Result<Value, String> {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .ok_or("ExitWorktree: missing action")?;
    let name = arguments
        .get("worktree_name")
        .and_then(Value::as_str)
        .ok_or("ExitWorktree: missing worktree_name")?;
    let discard = arguments
        .get("discard_changes")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // 通过 manager 重建 session 上下文（路径/分支/基线）。
    let session = manager
        .session_from_name(name)
        .await
        .map_err(|e| format!("ExitWorktree failed: {e}"))?;

    match action {
        "keep" => {
            let _ = manager.keep(&session).await;
            Ok(json!({
                "action": "keep",
                "worktree_path": session.worktree_path.to_string_lossy(),
                "message": format!("Kept worktree at {}", session.worktree_path.display()),
            }))
        }
        "remove" => {
            match manager.remove(&session, discard).await {
                Ok(summary) => Ok(json!({
                    "action": "remove",
                    "worktree_path": session.worktree_path.to_string_lossy(),
                    "discarded_files": summary.changed_files,
                    "discarded_commits": summary.commits,
                    "message": format!("Removed worktree at {}", session.worktree_path.display()),
                })),
                Err(e) => Ok(json!({
                    "action": "remove",
                    "error": e.to_string(),
                    "requires_confirmation": true,
                })),
            }
        }
        other => Err(format!("ExitWorktree: unknown action `{other}`")),
    }
}

/// 返回 worktree 工具列表（绑定到 manager）。
pub fn worktree_tools(manager: Arc<WorktreeManager>) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(EnterWorktree::new(manager.clone())),
        Arc::new(ExitWorktree::new(manager)),
    ]
}
