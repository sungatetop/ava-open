//! goal 感知工具 — `GetGoal` / `CreateGoal` / `UpdateGoal`（对齐 claude-code
//! `GoalTool`、codex `get_goal` / `create_goal` / `update_goal`，dsh `command-goal`）。
//!
//! 设计要点（见 `docs/design/goal-dsh-full-alignment-plan.md` §4.4 / §4.6 / §5）：
//!
//! - **统一动作入口**：`UpdateGoal` 的 `action` = edit | pause | resume | complete |
//!   blocked（clear 不注册为模型工具——清除只走用户通道 `/v1/goal`）。
//! - **权限矩阵**（`requireDirectHuman`）：create / edit / pause / resume 只在
//!   **人类直接主导的回合**（[`TurnSource::DirectHuman`]）可用；complete / blocked
//!   额外允许 goal 自动续跑轮（[`TurnSource::GoalRound`]）——无人值守路径不得
//!   自我扩权；blocked 另需 `rounds_started >= 3`（防一轮就放弃）。
//! - **用户主权**：恢复**持久 Paused** 目标被拒（pause 是用户动作，模型不得自解）。
//! - **全操作 ref CAS**：先读当前引用再提交，并发修改 → `StaleRef` 拒绝，绝不覆盖。
//! - **wrapup**（§4.6）：goal 轮内 complete / blocked 成功时在工具结果追加
//!   `<goal_complete>` / `<goal_blocked>` 收尾引导（等价 dsh `deferContext`），
//!   要求模型写下一条面向用户的收尾消息且不再调用工具。
//!
//! 状态迁移全部经 `goal_service` 单入口收敛（CAS → 门禁 → append），工具层不做
//! 任何直写。完成判定（对齐 codex）：无独立判题——模型在完成审计通过后自主标记。

use std::sync::atomic::AtomicU8;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::goal::{
    GoalBlockCode, GoalFold, GoalPhase, GoalSnapshot, GoalStore, MAX_GOAL_ROUNDS_DEFAULT,
};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use ava_harness::transcript::goal_service::{self, GoalCommandError, GoalCommandOutcome};
use crate::session_run::TurnSource;

/// 权限矩阵拒绝码：动作需要人类直接主导的回合（`requireDirectHuman`）。
const ERR_REQUIRES_HUMAN: &str = "GOAL_TOOL_REQUIRES_HUMAN";
/// 权限矩阵拒绝码：模型自报阻塞过早（`rounds_started` 未达门槛）。
const ERR_BLOCKED_TOO_EARLY: &str = "GOAL_TOOL_BLOCKED_TOO_EARLY";
/// 权限矩阵拒绝码：持久 Paused 目标仅用户可恢复。
const ERR_RESUME_PAUSED: &str = "GOAL_TOOL_RESUME_PAUSED";

/// 模型自报阻塞的最小已开始轮次（对齐 dsh：一轮就放弃不算阻塞）。
const MIN_ROUNDS_FOR_BLOCKED: u32 = 3;

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 带回执段的结果：JSON 结果 + 可选 wrapup 引导文本块（模型面独立成段）。
fn result_with_wrapup(value: Value, wrapup: Option<String>) -> AgentToolResult {
    let mut result = native_result(value);
    if let Some(text) = wrapup {
        result.content.push(ContentBlock::Text { text });
    }
    result
}

/// 「无活跃目标可更新」的结构化结果（保持旧工具语义：不作为失败返回，模型可读）。
fn no_goal_result() -> AgentToolResult {
    native_result(json!({ "ok": false, "error": "no active goal to update" }))
}

/// 目标快照投影（v:2 事件流视图：相位 × 轮次上限 × 阻塞原因；无 token / elapsed
/// 遥测——资源闸门只有轮次上限，对齐 dsh「round cap, not resource budget」）。
fn goal_snapshot(goal: &GoalSnapshot) -> Value {
    json!({
        "id": goal.id,
        "revision": goal.revision,
        "objective": goal.objective,
        "phase": goal.phase.label(),
        "max_goal_rounds": goal.max_goal_rounds,
        "blocked_reason": goal.blocked_reason.as_ref().map(|b| {
            json!({ "code": b.code.as_str(), "message": b.message })
        }),
    })
}

/// `requireDirectHuman`：仅人类直接主导的回合可执行该动作。
fn require_direct_human(
    probe: &Arc<AtomicU8>,
    tool: &str,
    action: &str,
) -> Result<(), ToolFailure> {
    if TurnSource::of(probe) == TurnSource::DirectHuman {
        return Ok(());
    }
    Err(ToolFailure::message(format!(
        "{tool}: {ERR_REQUIRES_HUMAN}: `{action}` requires direct human input; autonomous \
         (goal round / background) turns cannot {action} the goal — ask the user to do it."
    )))
}

/// `requireDirectHuman || goalRound`：人类回合或 goal 自动续跑轮均可执行。
fn require_human_or_goal_round(
    probe: &Arc<AtomicU8>,
    tool: &str,
    action: &str,
) -> Result<(), ToolFailure> {
    match TurnSource::of(probe) {
        TurnSource::DirectHuman | TurnSource::GoalRound => Ok(()),
        TurnSource::NonHuman => Err(ToolFailure::message(format!(
            "{tool}: {ERR_REQUIRES_HUMAN}: `{action}` is unavailable in this turn (no human \
             input, not a goal round)."
        ))),
    }
}

/// 折叠当前 goal 事件流（无会话绑定 / 事件流损坏 → 工具失败）。
fn current_fold(store: &GoalStore) -> Result<GoalFold, ToolFailure> {
    store
        .seed_legacy()
        .map_err(|e| ToolFailure::message(format!("GoalStore: {e}")))?;
    store
        .fold()
        .map_err(|e| ToolFailure::message(format!("GoalStore: {e}")))
}

/// 收尾引导段（§4.6：goal 轮内终态迁移后要求模型写给用户的话，且不再调工具）。
fn wrapup_block(kind: &str, goal: &GoalSnapshot, blocker: Option<(&str, &str)>) -> String {
    match (kind, blocker) {
        ("goal_complete", _) => format!(
            "<goal_complete>\nThe goal has been marked complete:\n  objective: {}\n\nWrite your \
             next message as a user-facing wrap-up: what was achieved, and anything left over.\n\
             Do not call any more tools in this turn.\n</goal_complete>",
            goal.objective
        ),
        (_, Some((code, message))) => format!(
            "<goal_blocked code=\"{code}\">\nThe goal is now blocked:\n  objective: {}\n  \
             blocker: {message}\n\nWrite your next message for the user: what is blocking \
             progress and what they need to do to unblock it.\nDo not call any more tools in \
             this turn.\n</goal_blocked>",
            goal.objective
        ),
        (_, None) => format!(
            "<goal_blocked>\nThe goal is now blocked (objective: {}).\nDo not call any more \
             tools in this turn.\n</goal_blocked>",
            goal.objective
        ),
    }
}

/// 服务层结果 → 工具结果（无目标保持旧语义；CAS / 迁移拒绝转为可读失败）。
/// `wrapup = true` 时（goal 轮内终态迁移）追加收尾引导段。
fn apply_outcome(
    outcome: Result<GoalCommandOutcome, GoalCommandError>,
    tool: &str,
    action: &str,
    wrapup: bool,
) -> Result<AgentToolResult, ToolFailure> {
    match outcome {
        Ok(GoalCommandOutcome::Updated(goal)) => {
            let wrapup = wrapup.then(|| {
                wrapup_block(
                    match action {
                        "complete" => "goal_complete",
                        _ => "goal_blocked",
                    },
                    &goal,
                    goal.blocked_reason
                        .as_ref()
                        .map(|b| (b.code.as_str(), b.message.as_str())),
                )
            });
            Ok(result_with_wrapup(
                json!({
                    "ok": true,
                    "action": action,
                    "phase": goal.phase.label(),
                    "goal": goal_snapshot(&goal),
                }),
                wrapup,
            ))
        }
        Ok(GoalCommandOutcome::Cleared) => unreachable!("goal updates always yield a snapshot"),
        Err(GoalCommandError::NoGoal) => Ok(no_goal_result()),
        Err(err) => Err(ToolFailure::message(format!("{tool}: {err}"))),
    }
}

/// `GetGoal` — 读取当前目标快照（无目标返回 `goal: null`）。
pub struct GetGoalTool {
    store: GoalStore,
}

impl GetGoalTool {
    pub fn new(store: GoalStore) -> Self {
        Self { store }
    }
}

impl AgentTool for GetGoalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "GetGoal".into(),
            description: Some(
                "Read the current persisted goal, if any. Returns the goal objective, its phase \
                 (Active / Paused / Blocked / Complete), the round cap (max_goal_rounds) and, \
                 when blocked, the blocking reason. Use this when you need to recall what \
                 long-running objective you are pursuing. No arguments."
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
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "goal".into(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let store = self.store.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            match goal_service::goal_view(&store) {
                Ok(Some(goal)) => Ok(native_result(json!({ "goal": goal_snapshot(&goal) }))),
                Ok(None) => Ok(native_result(json!({ "goal": null }))),
                Err(err) => Err(ToolFailure::message(format!("GetGoal: {err}"))),
            }
        })
    }
}

/// `CreateGoal` — 由模型自建长期目标（对齐 codex `create_goal`）。
///
/// 设计：`goal-auto-create-design.md` §4.2 A（高度自治口径：不区分创建来源、不要审批、
/// 不强制预算——成本护栏由 per-goal 轮次上限与阻塞审计承担）。
///
/// 护栏：
/// - **需人类在场**（`TurnSource::DirectHuman`）：无人值守回合不得自行开设长期目标；
/// - 已有非完成态目标时**报错**，不覆盖用户设定的目标（替换权保留给 HTTP `/v1/goal`）；
/// - 目标文案校验（非空 / 长度上限）由 `goal_service` 统一承担；
/// - 以当前引用做 CAS（覆盖已完成目标时不允许踩掉并发变更）。
///
/// 无 token 预算参数（对齐 dsh「round cap, not resource budget」）：目标只受
/// 轮次上限、阻塞审计与用户 pause/interrupt 约束。
pub struct CreateGoalTool {
    store: GoalStore,
    probe: Arc<AtomicU8>,
}

impl CreateGoalTool {
    pub fn new(store: GoalStore, probe: Arc<AtomicU8>) -> Self {
        Self { store, probe }
    }
}

impl AgentTool for CreateGoalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "CreateGoal".into(),
            description: Some(
                "Create a persisted goal for a long-running objective that spans multiple \
                 rounds. Use it when the user asks for a multi-step objective that cannot finish \
                 in one turn, or when you judge a task needs sustained work across turns. Do NOT \
                 create goals for one-shot tasks; if you already created one for a small task, \
                 call UpdateGoal(action=\"complete\") in the same turn. Fails when a non-complete \
                 goal already exists — finish it with UpdateGoal(action=\"complete\") first. \
                 Only available while the user is directly driving the turn. The goal is stopped \
                 by the round cap, by you marking it complete/blocked, or by the user's \
                 pause/interrupt."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "objective": {
                        "type": "string",
                        "description": "The goal objective (what must be achieved), in the user's language."
                    }
                },
                "required": ["objective"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "goal".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let objective = call
            .arguments
            .get("objective")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let store = self.store.clone();
        let probe = Arc::clone(&self.probe);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            require_direct_human(&probe, "CreateGoal", "create")?;
            // 覆盖已完成目标时带引用 CAS；无目标 / 并发清除 → None（新建）。
            let expected = current_fold(&store)?.goal_ref();
            // 已有非完成态目标时报错，避免模型覆盖用户设定的目标。检查与写入
            // 在服务层同一 commit 临界区内：并发 create 不会双双通过检查。
            match goal_service::create_goal(
                &store,
                &objective,
                MAX_GOAL_ROUNDS_DEFAULT,
                expected.as_ref(),
            ) {
                Ok(GoalCommandOutcome::Updated(goal)) => Ok(native_result(json!({
                    "ok": true,
                    "goal": goal_snapshot(&goal),
                    "note": "goal created; it will auto-continue across rounds until complete, blocked or interrupted",
                }))),
                Ok(GoalCommandOutcome::Cleared) => {
                    unreachable!("create_goal always yields a snapshot")
                }
                Err(GoalCommandError::AlreadyExists { current }) => Err(ToolFailure::message(
                    format!(
                        "CreateGoal: a goal already exists ({}); complete it with UpdateGoal or \
                         ask the user to clear it before creating a new one",
                        current.objective
                    ),
                )),
                Err(other) => Err(ToolFailure::message(format!("CreateGoal: {other}"))),
            }
        })
    }
}

/// `UpdateGoal` — 统一动作入口（edit / pause / resume / complete / blocked）。
///
/// 动作 × 权限（方案 §4.4 矩阵）：
///
/// | action   | 相位约束           | 权限                                   |
/// |----------|--------------------|----------------------------------------|
/// | edit     | 非 complete        | 仅人类直接主导回合                     |
/// | pause    | active             | 仅人类直接主导回合                     |
/// | resume   | 非 complete        | 仅人类直接主导回合（且不可恢复 Paused）|
/// | complete | 非 complete        | 人类回合或 goal 自动续跑轮             |
/// | blocked  | active             | 人类回合或 goal 轮，且 rounds >= 3     |
///
/// 清除（clear）不注册为模型工具：仅用户经 `/v1/goal` 或前端操作。
pub struct UpdateGoalTool {
    store: GoalStore,
    probe: Arc<AtomicU8>,
}

impl UpdateGoalTool {
    pub fn new(store: GoalStore, probe: Arc<AtomicU8>) -> Self {
        Self { store, probe }
    }
}

/// `UpdateGoal` 动作（`action` 参数的类型化解析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoalAction {
    Edit,
    Pause,
    Resume,
    Complete,
    Blocked,
}

impl GoalAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "edit" => Some(Self::Edit),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "complete" => Some(Self::Complete),
            "blocked" => Some(Self::Blocked),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Complete => "complete",
            Self::Blocked => "blocked",
        }
    }
}

impl AgentTool for UpdateGoalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UpdateGoal".into(),
            description: Some(
                "Update the persisted goal. `action` is one of: edit (rewrite the objective), \
                 pause, resume, complete (only after a Completion Audit that verified the goal is \
                 genuinely achieved), blocked (with a `reason` — an insurmountable obstacle such \
                 as missing credentials or an external outage). complete / blocked are allowed \
                 inside autonomous goal rounds; edit / pause / resume require the user to be \
                 driving the turn. A goal paused by the user cannot be resumed by the model. \
                 Clearing the goal is a user-only action."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["edit", "pause", "resume", "complete", "blocked"],
                        "description": "The goal mutation to apply."
                    },
                    "objective": {
                        "type": "string",
                        "description": "New objective text (required when action=edit)."
                    },
                    "reason": {
                        "type": "string",
                        "description": "Why the goal is blocked (required when action=blocked)."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "goal".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let probe = Arc::clone(&self.probe);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let raw = arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(action) = GoalAction::parse(raw) else {
                return Err(ToolFailure::message(format!(
                    "UpdateGoal: unknown action `{raw}` (expected edit | pause | resume | \
                     complete | blocked)"
                )));
            };
            // ① 权限矩阵（执行时判定：探针随 turn / steering 刷新）。
            match action {
                GoalAction::Edit | GoalAction::Pause | GoalAction::Resume => {
                    require_direct_human(&probe, "UpdateGoal", action.as_str())?;
                }
                GoalAction::Complete | GoalAction::Blocked => {
                    require_human_or_goal_round(&probe, "UpdateGoal", action.as_str())?;
                }
            }
            // ② 读当前折叠（拿到引用做 CAS；也为 blocked 门槛取轮次）。
            let fold = current_fold(&store)?;
            let Some(current) = fold.snapshot().cloned() else {
                return Ok(no_goal_result());
            };
            let expected = Some(current.goal_ref());
            // ③ 动作分派（全部经 goal_service 单入口，CAS 期望引用统一携带）。
            match action {
                GoalAction::Edit => {
                    let Some(objective) = arguments.get("objective").and_then(Value::as_str)
                    else {
                        return Err(ToolFailure::message(
                            "UpdateGoal: `edit` requires `objective`",
                        ));
                    };
                    apply_outcome(
                        goal_service::edit_goal(&store, objective, expected.as_ref()),
                        "UpdateGoal",
                        action.as_str(),
                        false,
                    )
                }
                GoalAction::Pause => apply_outcome(
                    goal_service::pause_goal(&store, expected.as_ref()),
                    "UpdateGoal",
                    action.as_str(),
                    false,
                ),
                GoalAction::Resume => {
                    // 用户主权：持久 Paused 只能由用户恢复（模型不得自解）。
                    if current.phase == GoalPhase::Paused {
                        return Err(ToolFailure::message(format!(
                            "UpdateGoal: {ERR_RESUME_PAUSED}: the goal was paused by the user; \
                             only the user can resume it."
                        )));
                    }
                    apply_outcome(
                        goal_service::resume_goal(&store, expected.as_ref()),
                        "UpdateGoal",
                        action.as_str(),
                        false,
                    )
                }
                GoalAction::Complete => {
                    let wrapup = TurnSource::of(&probe) == TurnSource::GoalRound;
                    apply_outcome(
                        goal_service::complete_goal(&store, expected.as_ref()),
                        "UpdateGoal",
                        action.as_str(),
                        wrapup,
                    )
                }
                GoalAction::Blocked => {
                    // 防一轮就放弃：模型自报阻塞需已开始轮次达门槛。
                    let rounds = fold.rounds_started();
                    if rounds < MIN_ROUNDS_FOR_BLOCKED {
                        return Err(ToolFailure::message(format!(
                            "UpdateGoal: {ERR_BLOCKED_TOO_EARLY}: `blocked` requires at least \
                             {MIN_ROUNDS_FOR_BLOCKED} started goal rounds (current: {rounds}); \
                             keep working, or tell the user what is blocking you."
                        )));
                    }
                    let reason = arguments
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                        .ok_or_else(|| {
                            ToolFailure::message(
                                "UpdateGoal: `blocked` requires a non-empty `reason`",
                            )
                        })?;
                    let wrapup = TurnSource::of(&probe) == TurnSource::GoalRound;
                    apply_outcome(
                        goal_service::block_goal(
                            &store,
                            GoalBlockCode::model_reported(),
                            reason,
                            expected.as_ref(),
                        ),
                        "UpdateGoal",
                        action.as_str(),
                        wrapup,
                    )
                }
            }
        })
    }
}

/// 目标上下文分节（对齐 claude-code `<active-goal>` 上下文块）。
///
/// 经 runtime-context 快照 slot（`goal_source` → `SlotProjector`）以同 slot
/// 唯一的可替换节点每 turn 注入（内容变化换节点、无目标产 CLEARED/静默）。
/// 模型亦可经 `GetGoal` 工具主动拉取同一快照（见 `goal_snapshot`）。
pub fn goal_context_section(store: &GoalStore) -> Option<String> {
    // legacy v:1 流先 seed 迁移（幂等；v:2 已存在即跳过），再读 v:2 折叠视图。
    let _ = store.seed_legacy();
    let fold = store.fold().ok()?;
    let goal = fold.snapshot()?;
    Some(format!(
        "<active-goal phase=\"{}\" rounds=\"{}/{}\">\n{}\n</active-goal>",
        goal.phase.label(),
        fold.rounds_started(),
        goal.max_goal_rounds,
        goal.objective,
    ))
}

#[cfg(test)]
#[path = "goal_tool_tests.rs"]
mod tests;

