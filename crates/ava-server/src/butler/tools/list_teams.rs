//! `list_teams` 工具（团队盘点 + 单团队详情，ADR-013 D1 阶段 A「看得见」）。
//!
//! 管家此前对智能体团队结构性不可见：团队元数据走 `/v1/agent-teams` HTTP 面，
//! 事件走 per-team WS，两者都不在 butler 工具面内。本工具补上只读查询：管家要
//! 回答「我那支团队跑到哪了 / 有哪些团队 / 任务完成了几条」时，不必让用户手动
//! 切到团队界面。
//!
//! 运行态以 `is_running`（调度器内存）为准，而非 `state.json`——进程重启后
//! `state.json` 可能是陈旧的 `running`，磁盘状态不可信。
//!
//! 只读、限条数；`team_id` 给定时返回单团队详情（成员 + 任务看板摘要）。

use std::path::Path;
use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{arg_str, resolve_workspace_in, text_result};
use crate::agent_team::{
    AgentTeamService, CoordMode, TeamDef, TeamMode, TeamState, TeamStatus, TeamTask,
    TeamTaskStatus, TeamSummary,
};

/// 缺省返回条数（团队体量远小于会话，20 已足够管家一眼看全）。
const DEFAULT_LIMIT: usize = 20;

/// 单次返回条数上限。
const MAX_LIMIT: usize = 50;

/// 详情模式下任务看板返回条数（看板可能很长，只回可监督的窗口）。
const TASK_PREVIEW_MAX: usize = 20;

pub(super) struct ListTeamsTool {
    teams: Arc<AgentTeamService>,
    /// butler 座位分区（P5）：团队元数据读一律走该分区。
    partition: Arc<UserPartition>,
}

impl ListTeamsTool {
    pub(super) fn new(teams: Arc<AgentTeamService>, partition: Arc<UserPartition>) -> Self {
        Self { teams, partition }
    }

    /// 单团队详情：定义 + 运行态 + 任务看板摘要。
    async fn detail(&self, ws: &Path, team_id: &str) -> Result<AgentToolResult, ToolFailure> {
        let (def, state) = self
            .teams
            .get(&self.partition, ws, team_id)
            .map_err(|err| ToolFailure::message(format!("list_teams: {err}")))?;
        let running = self.teams.is_running(team_id).await;
        let tasks = self.teams.tasks(&self.partition, ws, team_id).ok();
        let workdir = self
            .teams
            .workspace_path(&self.partition, ws, team_id)
            .to_string_lossy()
            .to_string();

        let details = json!({
            "team": headline(&def, &state, running, &workdir),
            "members": def
                .members
                .iter()
                .map(|m| {
                    json!({
                        "member_id": m.member_id,
                        "name": m.name,
                        "role": m.role.as_str(),
                        "role_label": m.role.label(),
                        "is_leader": m.is_leader,
                        "phase": m.phase.as_str(),
                    })
                })
                .collect::<Vec<Value>>(),
            "tasks": {
                "plan": tasks.as_ref().and_then(|t| t.plan.clone()),
                "total": tasks.as_ref().map_or(0, |t| t.tasks.len()),
                "done": tasks
                    .as_ref()
                    .map_or(0, |t| t.tasks.iter().filter(|x| x.status == TeamTaskStatus::Done).count()),
                "items": tasks
                    .as_ref()
                    .map(|t| t.tasks.iter().take(TASK_PREVIEW_MAX).map(task_view).collect::<Vec<Value>>())
                    .unwrap_or_default(),
            },
        });

        let mut text = format!(
            "Team {} (id: {}) [{}]\nMode: {} ({})\nTurn: {} / max {}",
            def.name,
            def.team_id,
            status_line(state.status, running),
            def.mode.label(),
            mode_str(def.mode),
            state.turn,
            def.max_turns,
        );
        text.push_str(&format!(
            "\nWorkdir: {} ({workdir}) | Workspace: {}",
            def.workdir_mode.as_str(),
            def.workspace_path.as_deref().unwrap_or("-")
        ));
        text.push_str(&format!("\nCoord: {}", coord_mode_str(def.coord_mode)));
        text.push_str(&format!("\nTopic: {}", def.topic));
        if let Some(active) = state.active_member.as_deref() {
            text.push_str(&format!("\nActive member: {active}"));
        }
        text.push_str(&format!("\nMembers ({}):", def.members.len()));
        for m in &def.members {
            text.push_str(&format!(
                "\n  - {} ({}) role={}{} phase={}",
                m.name,
                m.member_id,
                m.role.as_str(),
                if m.is_leader { " leader=yes" } else { "" },
                m.phase.as_str()
            ));
        }
        let total_tasks = tasks.as_ref().map_or(0, |t| t.tasks.len());
        let done = tasks
            .as_ref()
            .map_or(0, |t| t.tasks.iter().filter(|x| x.status == TeamTaskStatus::Done).count());
        text.push_str(&format!(
            "\nTasks ({done}/{total_tasks} done, showing at most {TASK_PREVIEW_MAX}):"
        ));
        let items = tasks.as_ref().map(|t| &t.tasks);
        if total_tasks == 0 {
            text.push_str("\n  (no tasks yet)");
        }
        for task in items.into_iter().flatten().take(TASK_PREVIEW_MAX) {
            text.push_str(&task_line(task));
        }
        if let Some(plan) = tasks.as_ref().and_then(|t| t.plan.as_deref()) {
            text.push_str(&format!("\nPlan: {plan}"));
        }
        Ok(text_result(text, details))
    }

    /// 列表行文本（模型面）。
    fn summary_line(index: usize, summary: &TeamSummary, running: bool, workdir: &str) -> String {
        format!(
            "\n{index}. {} (id: {}) [{}] | {} | members: {} | workdir: {workdir}\n   Topic: {}",
            summary.name,
            summary.team_id,
            status_line(summary.status, running),
            summary.mode.label(),
            summary.member_count,
            summary.topic,
        )
    }
}

impl AgentTool for ListTeamsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "list_teams".to_string(),
            description: Some(
                "List the user's agent teams (team id/name/topic/mode/status/turn/member \
                 count/workdir) under the active workspace. Pass team_id to get one team's \
                 detail: members with roles, live running state, and the task board (plan + \
                 per-task status/assignee/deliverable). Use it when the user asks how a team is \
                 doing, which teams exist, or what remains on a team's task board. Read-only."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "team_id": {
                        "type": "string",
                        "description": "Team id for detail mode (members + task board); omit to list all teams"
                    },
                    "running_only": {
                        "type": "boolean",
                        "description": "Only return teams whose scheduler is currently running (default false)"
                    },
                    "limit": {
                        "type": "integer",
                        "description": format!("Max entries to return (default {DEFAULT_LIMIT}, max {MAX_LIMIT})")
                    }
                },
                "required": []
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
                return Err(ToolFailure::message("list_teams: cancelled"));
            }
            // 激活工作空间与管家其余工具同源（active_workspace.json → 缺省隔离区）。
            let ws = resolve_workspace_in(&self.partition, None);
            let ws_path = Path::new(&ws);
            if let Some(team_id) = arg_str(&call.arguments, "team_id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return self.detail(ws_path, team_id).await;
            }

            let limit = call
                .arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(DEFAULT_LIMIT, |n| (n as usize).clamp(1, MAX_LIMIT));
            let running_only = call
                .arguments
                .get("running_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let teams = self
                .teams
                .list(&self.partition, ws_path)
                .map_err(|err| ToolFailure::message(format!("list_teams: {err}")))?;
            let total = teams.len();
            let mut views: Vec<Value> = Vec::new();
            let mut text = String::new();
            for summary in &teams {
                let running = self.teams.is_running(&summary.team_id).await;
                if running_only && !running {
                    continue;
                }
                if views.len() >= limit {
                    break;
                }
                let workdir = self
                    .teams
                    .workspace_path(&self.partition, ws_path, &summary.team_id)
                    .to_string_lossy()
                    .to_string();
                views.push(json!({
                    "team_id": summary.team_id,
                    "name": summary.name,
                    "topic": summary.topic,
                    "mode": mode_str(summary.mode),
                    "mode_label": summary.mode.label(),
                    "status": status_str(summary.status),
                    "running": running,
                    "member_count": summary.member_count,
                    "workdir": workdir,
                    "created_at": summary.created_at,
                }));
                text.push_str(&Self::summary_line(views.len(), summary, running, &workdir));
            }

            let head = if views.is_empty() {
                format!(
                    "No {} under workspace {ws} ({total} in total).",
                    if running_only { "running teams" } else { "teams" }
                )
            } else {
                format!(
                    "{} teams under workspace {ws} ({total} in total, showing at most {limit}):",
                    views.len()
                )
            };
            Ok(text_result(format!("{head}{text}"), json!({
                "workspace": ws,
                "total": total,
                "returned": views.len(),
                "running_only": running_only,
                "teams": views,
            })))
        })
    }
}

/// 列表行 / 详情头共用的字段口径。
fn headline(def: &TeamDef, state: &TeamState, running: bool, workdir: &str) -> Value {
    json!({
        "team_id": def.team_id,
        "name": def.name,
        "topic": def.topic,
        "mode": mode_str(def.mode),
        "mode_label": def.mode.label(),
        "coord_mode": coord_mode_str(def.coord_mode),
        "status": status_str(state.status),
        "running": running,
        "turn": state.turn,
        "active_member": state.active_member,
        "member_count": def.members.len(),
        "max_turns": def.max_turns,
        "workdir_mode": def.workdir_mode.as_str(),
        "workdir": workdir,
        "workspace_path": def.workspace_path,
        "created_at": def.created_at,
    })
}

/// 任务项的结构化视图（`details` 面）。
fn task_view(task: &TeamTask) -> Value {
    json!({
        "task_id": task.task_id,
        "title": task.title,
        "assignee": task.assignee,
        "status": task_status_str(task.status),
        "revision": task.revision,
        "deliverable": task.deliverable,
    })
}

/// 任务项的文本行（`content` 面）。
fn task_line(task: &TeamTask) -> String {
    let mut line = format!(
        "\n  - {} [{}] {} by {}",
        task.task_id,
        task_status_str(task.status),
        task.title,
        task.assignee
    );
    if let Some(deliverable) = task.deliverable.as_deref() {
        line.push_str(&format!(" -> {deliverable}"));
    }
    line
}

/// 运行态标签：调度器在跑即 `running`（覆盖 `state.json` 的陈旧状态）。
fn status_line(status: TeamStatus, running: bool) -> &'static str {
    if running {
        return "running";
    }
    status_str(status)
}

fn status_str(status: TeamStatus) -> &'static str {
    match status {
        TeamStatus::Idle => "idle",
        TeamStatus::Running => "running",
        TeamStatus::Paused => "paused",
        TeamStatus::Finished => "finished",
    }
}

fn mode_str(mode: TeamMode) -> &'static str {
    match mode {
        TeamMode::Brainstorm => "brainstorm",
        TeamMode::Debate => "debate",
        TeamMode::Socratic => "socratic",
        TeamMode::Meeting => "meeting",
        TeamMode::Collaboration => "collaboration",
    }
}

fn coord_mode_str(mode: CoordMode) -> &'static str {
    match mode {
        CoordMode::Flat => "flat",
        CoordMode::LeaderDriven => "leader_driven",
    }
}

fn task_status_str(status: TeamTaskStatus) -> &'static str {
    match status {
        TeamTaskStatus::Todo => "todo",
        TeamTaskStatus::InProgress => "in_progress",
        TeamTaskStatus::Done => "done",
    }
}
