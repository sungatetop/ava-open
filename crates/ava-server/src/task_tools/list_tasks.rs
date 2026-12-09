//! `list_tasks` 工具：列出当前用户的定时任务（查）。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{fmt_time, source_label, text_result};
use crate::tasks::TaskManager;

/// 列出全部任务（含用户 UI 创建的 `owner` 任务）：模型盘点既有任务的入口，
/// 也支撑用户「我的定时任务有哪些」类问询。
pub(crate) struct ListTasksTool {
    tasks: Arc<TaskManager>,
}

impl ListTasksTool {
    pub(crate) fn new(tasks: Arc<TaskManager>) -> Self {
        Self { tasks }
    }
}

impl AgentTool for ListTasksTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "list_tasks".to_string(),
            description: Some(
                "List scheduled reminder/automation tasks with id, title, schedule expression, \
                 enabled state, source (agent = agent-created via schedule_task, owner = \
                 user-created in the UI), and next/last run time. Use it to review existing \
                 tasks before creating similar ones, or when the user asks about their \
                 scheduled tasks/automations."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("schedule")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let cancel = cancel.clone();
        let tasks = Arc::clone(&self.tasks);
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolFailure::message("list_tasks: cancelled"));
            }
            let all = tasks.list_tasks().await;
            let lines: Vec<String> = all
                .iter()
                .map(|t| {
                    let next = t
                        .next_run
                        .as_deref()
                        .map(fmt_time)
                        .unwrap_or_else(|| "-".into());
                    let last = t
                        .last_run
                        .as_deref()
                        .map(fmt_time)
                        .unwrap_or_else(|| "-".into());
                    let state = if t.enabled { "enabled" } else { "paused" };
                    format!(
                        "- {} | {} | when: {} | {} | source: {} | next: {} | last: {}",
                        t.id,
                        t.description,
                        t.cron,
                        state,
                        source_label(t.source),
                        next,
                        last
                    )
                })
                .collect();
            let text = if all.is_empty() {
                "No scheduled tasks.".to_string()
            } else {
                format!("{} scheduled task(s):\n{}", all.len(), lines.join("\n"))
            };
            Ok(text_result(text, json!({ "tasks": &all })))
        })
    }
}
