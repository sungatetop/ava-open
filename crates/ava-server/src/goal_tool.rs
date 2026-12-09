//! goal 感知工具 — `GetGoal` / `CreateGoal` / `UpdateGoal`（对齐 claude-code
//! `GoalTool`、codex `get_goal` / `create_goal` / `UpdateGoal`）。
//!
//! 模型经 `GetGoal` 读取当前目标、经 `CreateGoal` 自建长期目标、经 `UpdateGoal` 在
//! 完成审计 / 连续阻塞审计后标记完成 / 阻塞。工具持有 `GoalStore`（按工作区解析
//! `goal.json`），状态迁移完全委托给 `ava_harness::transcript::goal` 的唯一权威状态机。
//!
//! 完成判定（对齐 codex）：无独立判题——模型在完成审计通过后经 `UpdateGoal(complete)`
//! 自主标记；pause / resume / 提额 / 清除由用户经前端或 `/v1/goal` 控制，模型不可触达。
//! `CreateGoal` 仅允许在**无目标或旧目标已 complete** 时新建（不覆盖用户设定的目标），
//! 且缺省预算兜底自动续跑成本。

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::goal::{GoalState, GoalStatus, GoalStore};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

/// 目标文案长度上限（与 `routes/goal.rs` 的 `MAX_GOAL_LEN` 及 ava-cli 对齐）。
///
/// 校验 helper 的下沉（`ava_harness::transcript::goal` 唯一权威）属设计
/// `goal-auto-create-design.md` §4.1 B1 范围，本处先复用同一上限值。
const MAX_OBJECTIVE_CHARS: usize = 4000;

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
                "Read the current persisted goal, if any. Returns the goal objective, status, \
                 token budget / tokens used, elapsed time and turns executed. Use this when \
                 you need to recall what long-running objective you are pursuing. No arguments."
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
            match store.load() {
                Some(goal) => Ok(native_result(json!({ "goal": goal_snapshot(&goal) }))),
                None => Ok(native_result(json!({ "goal": null }))),
            }
        })
    }
}

/// `CreateGoal` — 由模型自建长期目标（对齐 codex `create_goal`）。
///
/// 设计：`goal-auto-create-design.md` §4.2 A（高度自治口径：不区分创建来源、不要审批、
/// 不强制预算——成本护栏由 150 轮熔断与 blocked 三振承担）。
///
/// 护栏：
/// - 已有非完成态目标时**报错**，不覆盖用户设定的目标（替换权保留给 HTTP `/v1/goal`）；
/// - 目标文案非空且 ≤ [`MAX_OBJECTIVE_CHARS`]；
/// - `token_budget` 为可选透传字段，缺省不设预算上限。
pub struct CreateGoalTool {
    store: GoalStore,
}

impl CreateGoalTool {
    pub fn new(store: GoalStore) -> Self {
        Self { store }
    }
}

impl AgentTool for CreateGoalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "CreateGoal".into(),
            description: Some(
                "Create a persisted goal for a long-running objective that spans multiple \
                 turns. Use it when the user asks for a multi-step objective that cannot finish \
                 in one turn, or when you judge a task needs sustained work across turns. Do NOT \
                 create goals for one-shot tasks; if you already created one for a small task, \
                 call UpdateGoal(complete) in the same turn. Fails when a non-complete goal \
                 already exists — finish it with UpdateGoal(complete) first. `token_budget` is \
                 optional: omit it unless the user specified a budget; the goal is stopped by \
                 the turn cap, the blocked audit, or the user's pause/interrupt."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "objective": {
                        "type": "string",
                        "description": "The goal objective (what must be achieved), in the user's language."
                    },
                    "token_budget": {
                        "type": "integer",
                        "description": "Optional token budget; omit for no explicit budget.",
                        "minimum": 1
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
        let store = self.store.clone();
        let cancel = cancel.clone();
        let objective = call
            .arguments
            .get("objective")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let budget = call
            .arguments
            .get("token_budget")
            .and_then(Value::as_u64)
            .filter(|budget| *budget > 0);
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            if objective.is_empty() {
                return Err(ToolFailure::message(
                    "CreateGoal: `objective` must be a non-empty string",
                ));
            }
            if objective.chars().count() > MAX_OBJECTIVE_CHARS {
                return Err(ToolFailure::message(format!(
                    "CreateGoal: `objective` exceeds {MAX_OBJECTIVE_CHARS} characters"
                )));
            }
            // 已有非完成态目标时报错，避免模型覆盖用户设定的目标。
            let blocking = store
                .load()
                .filter(|goal| goal.status != GoalStatus::Complete);
            if let Some(existing) = blocking {
                return Err(ToolFailure::message(format!(
                    "CreateGoal: a non-complete goal already exists ({}); complete it with \
                     UpdateGoal or ask the user to clear it before creating a new one",
                    existing.objective
                )));
            }
            let goal = GoalState::new(objective.clone(), budget);
            store.save(&goal).map_err(|error| {
                ToolFailure::message(format!("CreateGoal: failed to persist goal: {error}"))
            })?;
            Ok(native_result(json!({
                "ok": true,
                "goal": goal_snapshot(&goal),
                "note": "goal created; it will auto-continue across turns until complete, blocked or interrupted",
            })))
        })
    }
}

/// `UpdateGoal` — 标记目标完成或记录一次阻塞尝试。
///
/// - `status: "complete"`：标记完成（模型应在完成审计通过后调用）。
/// - `status: "blocked"` + `reason`：记录一次阻塞尝试；连续 3 次相同原因才真正转 blocked。
///
/// 模型**不可** pause / resume / clear / 修改预算 —— 这些仅由用户经 `/goal` 或前端控制。
pub struct UpdateGoalTool {
    store: GoalStore,
}

impl UpdateGoalTool {
    pub fn new(store: GoalStore) -> Self {
        Self { store }
    }
}

impl AgentTool for UpdateGoalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UpdateGoal".into(),
            description: Some(
                "Update the persisted goal status. Use `status: \"complete\"` only after you have \
                 verified the goal is genuinely achieved (Completion Audit). Use \
                 `status: \"blocked\"` with a `reason` when you are unable to proceed due to an \
                 insurmountable obstacle (e.g. missing credentials, external service down) — the \
                 goal only becomes blocked after 3 consecutive identical reasons. The model \
                 cannot pause, resume, or clear the goal; those are user-only actions."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "enum": ["complete", "blocked"],
                        "description": "The status to set: complete or blocked."
                    },
                    "reason": {
                        "type": "string",
                        "description": "Reason for marking blocked (required when status=blocked)."
                    }
                },
                "required": ["status"]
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let status = arguments
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ToolFailure::message("UpdateGoal: missing `status` (complete | blocked)")
                })?
                .to_string();
            let mut goal = match store.load() {
                Some(g) => g,
                None => {
                    return Ok(native_result(
                        json!({ "ok": false, "error": "no active goal to update" }),
                    ));
                }
            };
            match status.as_str() {
                "complete" => {
                    goal.complete();
                    store.save(&goal).map_err(|e| {
                        ToolFailure::message(format!("UpdateGoal: save failed: {e}"))
                    })?;
                    Ok(native_result(json!({
                        "ok": true,
                        "status": "complete",
                        "tokens_used": goal.tokens_used,
                        "elapsed": goal.format_elapsed(),
                        "turns_executed": goal.turns_executed,
                    })))
                }
                "blocked" => {
                    let reason = arguments
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("unspecified")
                        .to_string();
                    goal.record_blocked(&reason);
                    let is_blocked = goal.status == GoalStatus::Blocked;
                    store.save(&goal).map_err(|e| {
                        ToolFailure::message(format!("UpdateGoal: save failed: {e}"))
                    })?;
                    Ok(native_result(json!({
                        "ok": true,
                        "blocked": is_blocked,
                        "blocked_attempts": goal.blocked_attempts,
                        "status": goal.status.label(),
                    })))
                }
                other => Err(ToolFailure::message(format!(
                    "UpdateGoal: unknown status `{other}` (expected complete | blocked)"
                ))),
            }
        })
    }
}

/// 目标快照（供 GetGoal 返回）。
fn goal_snapshot(goal: &ava_harness::transcript::goal::GoalState) -> Value {
    json!({
        "objective": goal.objective,
        "status": goal.status.label(),
        "token_budget": goal.token_budget,
        "tokens_used": goal.tokens_used,
        "elapsed": goal.format_elapsed(),
        "turns_executed": goal.turns_executed,
    })
}

/// 目标上下文分节（对齐 claude-code `<active-goal>` 上下文块）。
///
/// 经 runtime-context 快照 slot（`goal_source` → `SlotProjector`）以同 slot
/// 唯一的可替换节点每 turn 注入（内容变化换节点、无目标产 CLEARED/静默）。
/// 模型亦可经 `GetGoal` 工具主动拉取同一快照（见 `goal_snapshot`）。
pub fn goal_context_section(store: &GoalStore) -> Option<String> {
    let goal = store.load()?;
    Some(format!(
        "<active-goal status=\"{}\" elapsed=\"{}\" tokens=\"{}\" turns=\"{}\">\n{}\n</active-goal>",
        goal.status.label(),
        goal.format_elapsed(),
        goal.tokens_used,
        goal.turns_executed,
        goal.objective,
    ))
}

/// 自动续跑引导提示词（对齐 claude-code `buildContinuationPrompt` / codex continuation.md）。
///
/// 在目标为 active 且一轮结束、需要继续推进时注入，引导模型跨轮持续完成目标。
/// 完成判定为模型自主标记（对齐 codex）：提示词强化完成审计语义——模型必须自己
/// 判断目标是否达成、经 `UpdateGoal(complete)` 标记完成，且**不得接受代理信号、
/// 把不确定性当作已达成**（对齐 codex continuation.md 的 "do not accept proxy signals
/// and treat uncertainty as not achieved"）。
pub fn continuation_prompt(store: &GoalStore) -> Option<String> {
    let goal = store.load()?;
    if goal.status != GoalStatus::Active {
        return None;
    }
    Some(format!(
        "<goal-steering type=\"continuation\">\n\
         Keep working toward the active goal until it is genuinely complete. Do not stop after \
         partial progress.\n\n\
         Active goal: {objective}\n\
         Status: {status} · elapsed {elapsed} · tokens {tokens} · turns {turns}\n\n\
         Completion Audit: you are responsible for judging whether the goal is met. Before \
         calling UpdateGoal(complete), verify the work is actually done — run tests, check \
         output, confirm each requirement. Do NOT accept proxy signals (a passing lint, a \
         comment claiming done) as proof of completion; treat uncertainty as not achieved. \
         Only call UpdateGoal(complete) when you have concrete evidence every requirement \
         holds. If you cannot make progress, call UpdateGoal(blocked) with a reason.\n\n\
         Blocked Audit: only report blocked if you hit an insurmountable obstacle (missing \
         credentials, external service down). Difficulty or slow progress is not blocked.\n\
         </goal-steering>",
        objective = goal.objective,
        status = goal.status.label(),
        elapsed = goal.format_elapsed(),
        tokens = goal.tokens_used,
        turns = goal.turns_executed,
    ))
}

/// 预算耗尽引导提示词（对齐 claude-code `buildBudgetLimitPrompt`）。
pub fn budget_limit_prompt(store: &GoalStore) -> Option<String> {
    let goal = store.load()?;
    if goal.status != GoalStatus::BudgetLimited {
        return None;
    }
    Some(format!(
        "<goal-steering type=\"budget_limit\">\n\
         The token budget for the active goal has been exhausted. Stop substantive work now and \
         output a concise summary of what was completed, what remains, and any blockers.\n\
         Active goal: {objective}\n\
         Tokens used: {tokens} of budget {budget}\n\
         </goal-steering>",
        objective = goal.objective,
        tokens = goal.tokens_used,
        budget = goal.token_budget.unwrap_or(0),
    ))
}

#[cfg(test)]
#[path = "goal_tool_tests.rs"]
mod tests;
