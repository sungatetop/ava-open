//! 团队任务看板工具：`TeamTaskPlanWrite` / `Create` / `Update` / `List` / `Claim` / `Review`。

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::ToolCall;

use crate::agent_team::model::{ReviewStatus, TeamTask, TeamTaskStatus, TeamTasks};

use super::{check_revision, expected_revision, native_result, now_ms, status_str, TeamToolBase};

/// `TeamTaskPlanWrite` — 写入团队任务计划（`LeaderDriven` 下由负责人产出）。
pub(crate) struct TeamTaskPlanWrite {
    base: TeamToolBase,
}

impl AgentTool for TeamTaskPlanWrite {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "TeamTaskPlanWrite".into(),
            description: Some(
                "Write (overwrite) the team's execution plan text. Typically used by the team \
                 leader/planner to record the high-level plan before breaking it into tasks with \
                 TeamTaskCreate. Arguments: { plan: string }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "plan": { "type": "string", "description": "The team execution plan." }
                },
                "required": ["plan"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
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
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamTaskPlanWrite {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let plan = arguments
            .get("plan")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamTaskPlanWrite: missing `plan`".to_string())?
            .to_string();
        self.base.store.mutate_tasks(&self.base.team_id, |tasks| {
            tasks.plan = Some(plan.clone());
            tasks.updated_at = now_ms();
            Ok(())
        })?;
        self.base.notify_action("更新了团队执行计划".into());
        Ok(json!({ "ok": true, "plan": plan }))
    }
}

/// `TeamTaskCreate` — 创建一条团队任务（由负责人分派，或成员自建认领）。
pub(crate) struct TeamTaskCreate {
    base: TeamToolBase,
}

impl AgentTool for TeamTaskCreate {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        // 花名册注入描述：模型据此做出有意义的分派决策（不知道队友就无法分派）。
        let mut description = "Create a new task on the team task board. The creator is recorded \
             as the author; the assignee defaults to the caller unless specified. Arguments: \
             { title, description?, assignee? }."
            .to_string();
        if !self.base.roster.is_empty() {
            description.push_str(&format!(
                "\n\nTeam members eligible as assignee:\n{}",
                self.base.roster_summary()
            ));
        }
        ava_providers::types::ToolDefinition {
            name: "TeamTaskCreate".into(),
            description: Some(description),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Task title." },
                    "description": { "type": "string", "description": "Optional task description." },
                    "assignee": { "type": "string", "description": "Optional assignee member id (defaults to caller)." }
                },
                "required": ["title"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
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
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamTaskCreate {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let title = arguments
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamTaskCreate: missing `title`".to_string())?;
        let description = arguments
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string);
        let assignee = arguments
            .get("assignee")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| self.base.member_id.clone());
        // 分派校验：花名册可用时，assignee 必须是团队成员（协作只发生在团队内）。
        if !self.base.roster.is_empty() && !self.base.roster_ids().contains(&assignee) {
            return Err(format!(
                "assignee `{assignee}` 不在团队名单中，可选成员：\n{}",
                self.base.roster_summary()
            ));
        }
        let task_id = self.base.store.mutate_tasks(&self.base.team_id, |tasks| {
            let task_id = tasks.next_task_id();
            tasks.tasks.push(TeamTask {
                task_id: task_id.clone(),
                title: title.to_string(),
                description,
                assignee: assignee.clone(),
                status: TeamTaskStatus::Todo,
                revision: 0,
                deliverable: None,
                reviewer: None,
                review_status: None,
                linked_todo: None,
                exported_task_id: None,
            });
            tasks.updated_at = now_ms();
            Ok(task_id)
        })?;
        self.base
            .notify_action(format!("创建任务「{title}」并指派给 {assignee}"));
        Ok(json!({ "ok": true, "task_id": task_id, "revision": 0 }))
    }
}

/// `TeamTaskUpdate` — 更新任务状态与交付物（由负责人/执行者）。
pub(crate) struct TeamTaskUpdate {
    base: TeamToolBase,
}

impl AgentTool for TeamTaskUpdate {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "TeamTaskUpdate".into(),
            description: Some(
                "Update a task's status and/or deliverable. Only the assignee may update a task. \
                 status: todo | in_progress | done. Pass expected_revision exactly as shown in \
                 the latest TeamTaskList; if the task changed since you read it the update is \
                 rejected — re-list and retry. Arguments: { task_id, expected_revision, status?, \
                 deliverable? }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "expected_revision": { "type": "integer", "description": "Task revision from the latest TeamTaskList (optimistic lock)." },
                    "status": { "type": "string", "enum": ["todo", "in_progress", "done"] },
                    "deliverable": { "type": "string" }
                },
                "required": ["task_id", "expected_revision"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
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
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamTaskUpdate {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let task_id = arguments
            .get("task_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamTaskUpdate: missing `task_id`".to_string())?;
        let expected = expected_revision(&arguments, "TeamTaskUpdate")?;
        let (status, deliverable, title, revision) =
            self.base.store.mutate_tasks(&self.base.team_id, |tasks| {
                let task = tasks
                    .tasks
                    .iter_mut()
                    .find(|t| t.task_id == task_id)
                    .ok_or_else(|| format!("任务 {task_id} 不存在"))?;
                check_revision(task, expected)?;
                // 仅任务负责人可更新。
                if task.assignee != self.base.member_id {
                    return Err(format!(
                        "无权更新任务 {task_id}：仅负责人 {} 可更新",
                        task.assignee
                    ));
                }
                if let Some(status) = arguments.get("status").and_then(Value::as_str) {
                    task.status = match status {
                        "todo" => TeamTaskStatus::Todo,
                        "in_progress" => TeamTaskStatus::InProgress,
                        "done" => TeamTaskStatus::Done,
                        other => return Err(format!("未知状态 {other}")),
                    };
                }
                if let Some(d) = arguments.get("deliverable").and_then(Value::as_str) {
                    task.deliverable = Some(d.to_string());
                }
                task.revision += 1;
                tasks.updated_at = now_ms();
                Ok((
                    task.status,
                    task.deliverable.clone(),
                    task.title.clone(),
                    task.revision,
                ))
            })?;
        self.base
            .notify_action(format!("更新任务「{title}」状态为 {}", status_str(status)));
        Ok(
            json!({ "ok": true, "status": status, "deliverable": deliverable, "revision": revision }),
        )
    }
}

/// `TeamTaskList` — 读取任务看板（计划 + 任务列表）。
pub(crate) struct TeamTaskList {
    base: TeamToolBase,
}

impl AgentTool for TeamTaskList {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "TeamTaskList".into(),
            description: Some(
                "Read the team task board: the execution plan (if any) and all tasks with their \
                 status, assignee, deliverable and review status. No arguments."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("agent_team")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run().await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamTaskList {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self) -> Result<Value, String> {
        let tasks = self
            .base
            .store
            .load_tasks(&self.base.team_id)
            .unwrap_or_else(|_| TeamTasks::empty(&self.base.team_id));
        Ok(json!({ "plan": tasks.plan, "tasks": tasks.tasks }))
    }
}

/// `TeamTaskClaim` — 认领任务（把 assignee 设为当前成员）。
pub(crate) struct TeamTaskClaim {
    base: TeamToolBase,
}

impl AgentTool for TeamTaskClaim {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "TeamTaskClaim".into(),
            description: Some(
                "Claim a task by setting its assignee to the caller. Only allowed if the task is \
                 currently unassigned or assigned to the caller. Pass expected_revision exactly \
                 as shown in the latest TeamTaskList; on mismatch re-list and retry. Arguments: \
                 { task_id, expected_revision }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "expected_revision": { "type": "integer", "description": "Task revision from the latest TeamTaskList (optimistic lock)." }
                },
                "required": ["task_id", "expected_revision"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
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
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamTaskClaim {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let task_id = arguments
            .get("task_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamTaskClaim: missing `task_id`".to_string())?;
        let expected = expected_revision(&arguments, "TeamTaskClaim")?;
        let (assignee, title, revision) =
            self.base.store.mutate_tasks(&self.base.team_id, |tasks| {
                let task = tasks
                    .tasks
                    .iter_mut()
                    .find(|t| t.task_id == task_id)
                    .ok_or_else(|| format!("任务 {task_id} 不存在"))?;
                check_revision(task, expected)?;
                if task.assignee != self.base.member_id && !task.assignee.is_empty() {
                    return Err(format!("任务 {task_id} 已被 {} 认领", task.assignee));
                }
                task.assignee = self.base.member_id.clone();
                task.revision += 1;
                tasks.updated_at = now_ms();
                Ok((task.assignee.clone(), task.title.clone(), task.revision))
            })?;
        self.base.notify_action(format!("认领任务「{title}」"));
        Ok(json!({ "ok": true, "assignee": assignee, "revision": revision }))
    }
}

/// `TeamTaskReview` — 审核任务交付物（`LeaderDriven` 下由负责人审核）。
pub(crate) struct TeamTaskReview {
    base: TeamToolBase,
}

impl AgentTool for TeamTaskReview {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "TeamTaskReview".into(),
            description: Some(
                "Review a task's deliverable. The reviewer (caller) must not be the task's \
                 assignee. verdict: approved | rejected, with an optional comment. Pass \
                 expected_revision exactly as shown in the latest TeamTaskList; on mismatch \
                 re-list and retry. Arguments: { task_id, expected_revision, verdict, comment? }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "expected_revision": { "type": "integer", "description": "Task revision from the latest TeamTaskList (optimistic lock)." },
                    "verdict": { "type": "string", "enum": ["approved", "rejected"] },
                    "comment": { "type": "string" }
                },
                "required": ["task_id", "expected_revision", "verdict"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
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
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamTaskReview {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let task_id = arguments
            .get("task_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamTaskReview: missing `task_id`".to_string())?;
        let verdict = arguments
            .get("verdict")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamTaskReview: missing `verdict`".to_string())?;
        let comment = arguments
            .get("comment")
            .and_then(Value::as_str)
            .map(str::to_string);
        let expected = expected_revision(&arguments, "TeamTaskReview")?;
        let (review_status, title, revision) =
            self.base.store.mutate_tasks(&self.base.team_id, |tasks| {
                let task = tasks
                    .tasks
                    .iter_mut()
                    .find(|t| t.task_id == task_id)
                    .ok_or_else(|| format!("任务 {task_id} 不存在"))?;
                check_revision(task, expected)?;
                // 审核者不能审核自己负责的任务。
                if task.assignee == self.base.member_id {
                    return Err("审核者不能审核自己负责的任务".into());
                }
                task.reviewer = Some(self.base.member_id.clone());
                task.review_status = Some(match verdict {
                    "approved" => ReviewStatus::Approved,
                    "rejected" => ReviewStatus::Rejected,
                    other => return Err(format!("未知审核结论 {other}")),
                });
                task.revision += 1;
                tasks.updated_at = now_ms();
                Ok((task.review_status, task.title.clone(), task.revision))
            })?;
        self.base.notify_action(format!(
            "审核任务「{title}」：{}",
            if review_status == Some(ReviewStatus::Approved) {
                "通过"
            } else {
                "需返工"
            }
        ));
        Ok(json!({
            "ok": true,
            "review_status": review_status,
            "comment": comment,
            "revision": revision,
        }))
    }
}
