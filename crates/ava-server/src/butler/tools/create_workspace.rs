//! `create_workspace` 工具（设计 D11 / §5.2）：创建隔离工作空间并登记注册表，
//! 用于在隔离环境中指派 worker 处理特定任务（transcript/记忆经
//! `project_dir_for` 指纹天然隔离，不污染既有工作区）。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{text_result, valid_workspace_name};
use crate::workspaces::WorkspaceService;

pub(super) struct CreateWorkspaceTool {
    workspaces: Arc<WorkspaceService>,
    /// butler 座位分区（P5）：隔离工作空间落 `<partition>/workspaces/`。
    partition: Arc<UserPartition>,
}

impl CreateWorkspaceTool {
    pub(super) fn new(workspaces: Arc<WorkspaceService>, partition: Arc<UserPartition>) -> Self {
        Self {
            workspaces,
            partition,
        }
    }
}

impl AgentTool for CreateWorkspaceTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "create_workspace".to_string(),
            description: Some(
                "Create an isolated workspace (`<AVA_HOME>/workspaces/<name>/`) and \
                          register it in the workspace registry, for assigning workers to specific \
                          tasks in isolation. If the name already exists, returns the existing \
                          record idempotently."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Workspace name (letters/digits/underscore/hyphen only, <=64 chars)"
                    }
                },
                "required": ["name"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("butler")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let call = call.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolFailure::message("create_workspace: cancelled"));
            }
            let name = super::arg_str(&call.arguments, "name")
                .map(str::trim)
                .ok_or_else(|| ToolFailure::message("create_workspace: 'name' is required"))?;
            if !valid_workspace_name(name) {
                return Err(ToolFailure::message(
                    "create_workspace: name allows only letters/digits/underscore/hyphen, length 1-64",
                ));
            }
            // 工作区落 butler 座位分区（P5：显式分区，不读进程级当前用户）。
            let dir = self.partition.workspaces().join(name);
            let existed = dir.exists();
            std::fs::create_dir_all(&dir).map_err(|e| {
                ToolFailure::message(format!("create_workspace: failed to create directory: {e}"))
            })?;
            let info = self
                .workspaces
                .register(&self.partition, &dir.to_string_lossy())
                .map_err(ToolFailure::message)?
                .ok_or_else(|| {
                    ToolFailure::message("create_workspace: register returned no record")
                })?;

            let note = if existed {
                "already existed (returned idempotently)"
            } else {
                "created"
            };
            Ok(text_result(
                format!(
                    "Isolated workspace {note}: {} (id={}). Pass its path to the create_session workspace argument.",
                    info.path, info.id
                ),
                json!({
                    "id": info.id,
                    "path": info.path,
                    "name": info.name,
                    "existed": existed,
                }),
            ))
        })
    }
}
