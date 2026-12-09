//! `update_task` 工具：修改既有定时任务（改）——标题/提醒内容/触发时机/启停。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::{ToolCall, ToolDefinition};
use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{fmt_time, text_result};
use crate::tasks::{TaskInput, TaskManager};

/// 标题字数上限（与创建工具一致，进用户任务列表单行展示）。
const DESCRIPTION_MAX_CHARS: usize = 40;

/// 修改既有任务：仅覆盖显式传入的字段，其余保持原值；来源/工作空间绑定不变
/// （经 `TaskManager::update_task` 落库，next_run 仅在触发时机变化时重算）。
pub(crate) struct UpdateTaskTool {
    tasks: Arc<TaskManager>,
}

impl UpdateTaskTool {
    pub(crate) fn new(tasks: Arc<TaskManager>) -> Self {
        Self { tasks }
    }
}

impl AgentTool for UpdateTaskTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "update_task".to_string(),
            description: Some(
                "Update an existing scheduled task by id (from list_tasks): change its title \
                 (description), reminder content (prompt), schedule (when), or pause/resume it \
                 (enabled=false/true). Only provided fields are changed; prefer pausing over \
                 deleting when a recurring task should be kept."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Task id (from list_tasks)"
                    },
                    "description": {
                        "type": "string",
                        "description": "New title (<=40 chars, shown in the user task list)"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "New reminder content delivered when the task fires"
                    },
                    "when": {
                        "type": "string",
                        "description": "New schedule expression: at:RFC3339 (one-shot) / */Nm (interval) / cron (min hour day month weekday)"
                    },
                    "enabled": {
                        "type": "boolean",
                        "description": "false pauses the task, true resumes it"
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
                return Err(ToolFailure::message("update_task: cancelled"));
            }
            let id = super::arg_str(&call.arguments, "id")
                .map(str::to_string)
                .ok_or_else(|| ToolFailure::message("update_task: 'id' is required"))?;
            let existing = tasks.get(&id).ok_or_else(|| {
                ToolFailure::message(format!(
                    "update_task: unknown task id \"{id}\" (use list_tasks to find ids)"
                ))
            })?;

            // 可选字段合并：未提供的字段保持原值。
            let description = match super::arg_str(&call.arguments, "description").map(str::trim) {
                Some(s) if s.chars().count() > DESCRIPTION_MAX_CHARS => {
                    return Err(ToolFailure::message(format!(
                        "update_task: description exceeds {DESCRIPTION_MAX_CHARS} chars (got {})",
                        s.chars().count()
                    )));
                }
                Some(s) if !s.is_empty() => s.to_string(),
                _ => existing.description.clone(),
            };
            let prompt = super::arg_str(&call.arguments, "prompt")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| existing.prompt.clone());
            let when_provided = super::arg_str(&call.arguments, "when")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let when = when_provided
                .clone()
                .unwrap_or_else(|| existing.cron.clone());
            // 新触发时机校验：与创建工具同一套解析器/拒绝语义（入口拒绝，
            // 避免产生永不触发或立即风暴的脏任务）。
            if let Some(w) = &when_provided {
                let now = Utc::now();
                match tasks.calculate_next_run(w, now) {
                    None => {
                        return Err(ToolFailure::message(format!(
                            "update_task: cannot parse when expression \"{w}\" (supported: at:RFC3339 / */Nm / cron)"
                        )));
                    }
                    Some(t) if t <= now => {
                        return Err(ToolFailure::message(format!(
                            "update_task: when is in the past ({w}), provide a future time"
                        )));
                    }
                    Some(_) => {}
                }
            }
            let enabled_flag = call.arguments.get("enabled").and_then(Value::as_bool);

            tasks
                .update_task(
                    &id,
                    TaskInput {
                        description,
                        cron: when,
                        prompt,
                        workspace_path: existing.workspace_path.clone(),
                        session_mode: existing.session_mode,
                        source: existing.source,
                    },
                )
                .await
                .map_err(|e| ToolFailure::message(format!("update_task: {e}")))?;
            if let Some(enabled) = enabled_flag {
                tasks
                    .toggle_task(&id, enabled)
                    .await
                    .map_err(|e| ToolFailure::message(format!("update_task: {e}")))?;
            }

            let updated = tasks.get(&id);
            let (state, next_str) = updated
                .as_ref()
                .map(|t| {
                    (
                        if t.enabled { "enabled" } else { "paused" },
                        t.next_run
                            .as_deref()
                            .map(fmt_time)
                            .unwrap_or_else(|| "-".into()),
                    )
                })
                .unwrap_or(("enabled", "-".into()));
            let changed: Vec<&str> = [
                call.arguments.get("description").map(|_| "description"),
                call.arguments.get("prompt").map(|_| "prompt"),
                call.arguments.get("when").map(|_| "when"),
                enabled_flag.map(|_| "enabled"),
            ]
            .into_iter()
            .flatten()
            .collect();
            let fields = if changed.is_empty() {
                "no field changes".to_string()
            } else {
                changed.join(", ")
            };
            Ok(text_result(
                format!("Task \"{id}\" updated ({fields}; state: {state}, next run: {next_str})."),
                json!({ "id": id, "updated": changed, "task": updated }),
            ))
        })
    }
}
