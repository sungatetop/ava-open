//! `schedule_task` 工具（A2-1 自主节奏）：创建定时提醒/跟进任务（增）。
//!
//! 定时任务公共工具面（增查改删）之一，装配于所有会话（`handle_assembly` 经
//! `task_tools::build_all` 全会话注入，SOLO 对话与 butler 等共用）。任务落在
//! 既有 `tasks` 调度器（user.db `tasks` 表，agent 自建统一 `source='butler'`
//! 标签）：到期时调度器投递提醒信件到 butler 常驻会话（信件型触发，不派生
//! task 会话；butler 会话由 `ButlerHost::ensure` 启动期保证存在）。任务对用户
//! 可见、可暂停/删除（用户任务列表同列表展示）——「自主承诺」护栏的落点。
//! 硬顶 [`MAX_AGENT_TASKS`] 防提醒任务失控膨胀。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::{ToolCall, ToolDefinition};
use chrono::{Local, Utc};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{text_result, MAX_AGENT_TASKS};
use crate::tasks::{SessionMode, TaskInput, TaskManager, TaskSource};

/// 提醒标题最大字符数（进用户任务列表展示）。
const DESCRIPTION_MAX_CHARS: usize = 40;

pub(crate) struct ScheduleTaskTool {
    tasks: Arc<TaskManager>,
}

impl ScheduleTaskTool {
    pub(crate) fn new(tasks: Arc<TaskManager>) -> Self {
        Self { tasks }
    }
}

impl AgentTool for ScheduleTaskTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "schedule_task".to_string(),
            description: Some(
                "Schedule a timed reminder/follow-up task (e.g. \"check a session's result in 30 minutes\"). \
                 On due, a reminder letter is delivered to the butler session (no new session is spawned); \
                 tasks are user-visible and can be paused/deleted from the task list. \
                 `when` forms: at:2026-11-10T14:30:00+08:00 (one-shot) / */30m (interval) / cron (min hour day month weekday). \
                 Use list_tasks to review existing tasks; update_task / delete_task to manage them."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "Reminder title (<=40 chars, shown in the user task list)"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Reminder content delivered when the task fires"
                    },
                    "when": {
                        "type": "string",
                        "description": "Schedule expression: at:RFC3339 (one-shot) / */Nm (interval) / cron (min hour day month weekday)"
                    }
                },
                "required": ["description", "prompt", "when"]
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
                return Err(ToolFailure::message("schedule_task: cancelled"));
            }
            let description = super::arg_str(&call.arguments, "description")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(|| ToolFailure::message("schedule_task: 'description' is required"))?;
            if description.chars().count() > DESCRIPTION_MAX_CHARS {
                return Err(ToolFailure::message(format!(
                    "schedule_task: description exceeds {DESCRIPTION_MAX_CHARS} chars (got {})",
                    description.chars().count()
                )));
            }
            let prompt = super::arg_str(&call.arguments, "prompt")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(|| ToolFailure::message("schedule_task: 'prompt' is required"))?;
            let when = super::arg_str(&call.arguments, "when")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(|| ToolFailure::message("schedule_task: 'when' is required"))?;
            // when 校验：复用调度器同一套解析器——解析失败 / 过去时间一律拒绝
            // （入口拒绝，避免产生永不触发或立即风暴的脏任务）。
            let now = Utc::now();
            let next = tasks.calculate_next_run(&when, now);
            let next = match next {
                None => {
                    return Err(ToolFailure::message(format!(
                        "schedule_task: cannot parse when expression \"{when}\" (supported: at:RFC3339 / */Nm / cron)"
                    )));
                }
                Some(t) if t <= now => {
                    return Err(ToolFailure::message(format!(
                        "schedule_task: when is in the past ({when}), provide a future time"
                    )));
                }
                Some(t) => t,
            };
            // 硬顶护栏：自设任务上限（演进计划 §3），防失控膨胀。
            if tasks.count_by_source(TaskSource::Butler) >= MAX_AGENT_TASKS {
                return Err(ToolFailure::message(format!(
                    "schedule_task: agent task limit reached ({MAX_AGENT_TASKS}); clean up unused reminders in the user task list first"
                )));
            }
            let id = tasks
                .add_task(TaskInput {
                    description: description.clone(),
                    cron: when,
                    prompt,
                    workspace_path: None,
                    session_mode: SessionMode::Independent,
                    source: TaskSource::Butler,
                })
                .await
                .map_err(|e| ToolFailure::message(format!("schedule_task: {e}")))?;
            let next_str = next.with_timezone(&Local).format("%m-%d %H:%M").to_string();
            Ok(text_result(
                format!(
                    "Reminder task \"{description}\" created (id: {id}), next run {next_str}. \
                     The task is user-visible and can be paused/deleted in the user task list; \
                     on due, a reminder letter is delivered to the butler session. \
                     Manage it later with list_tasks / update_task / delete_task."
                ),
                json!({ "id": id, "description": description, "next_run": next_str }),
            ))
        })
    }
}
