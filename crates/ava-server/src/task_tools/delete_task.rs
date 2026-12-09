//! `delete_task` 工具：删除既有定时任务（删）——清理已完成/失效的提醒。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{arg_str, text_result};
use crate::tasks::TaskManager;

/// 删除既有任务：从任务列表移除；已运行/运行中的历史会话不受影响。
pub(crate) struct DeleteTaskTool {
    tasks: Arc<TaskManager>,
}

impl DeleteTaskTool {
    pub(crate) fn new(tasks: Arc<TaskManager>) -> Self {
        Self { tasks }
    }
}

impl AgentTool for DeleteTaskTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "delete_task".to_string(),
            description: Some(
                "Delete an existing scheduled task by id (from list_tasks). Use it to clean up \
                 finished or obsolete reminders; deleting frees a slot of the agent task limit. \
                 For recurring tasks that should be kept, pausing via update_task \
                 (enabled=false) is usually preferable."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Task id (from list_tasks)"
                    }
                },
                "required": ["id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("schedule")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let call = call.clone();
        let cancel = cancel.clone();
        let tasks = Arc::clone(&self.tasks);
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolFailure::message("delete_task: cancelled"));
            }
            let id = arg_str(&call.arguments, "id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(|| ToolFailure::message("delete_task: 'id' is required"))?;
            let existing = tasks.get(&id);
            let removed = tasks
                .remove_task(&id)
                .await
                .map_err(|e| ToolFailure::message(format!("delete_task: {e}")))?;
            if !removed {
                return Err(ToolFailure::message(format!(
                    "delete_task: unknown task id \"{id}\" (use list_tasks to find ids)"
                )));
            }
            let title = existing
                .as_ref()
                .map(|t| t.description.as_str())
                .unwrap_or("");
            Ok(text_result(
                format!(
                    "Task \"{id}\" ({title}) deleted; it no longer appears in the user task list."
                ),
                json!({ "id": id, "deleted": true }),
            ))
        })
    }
}
