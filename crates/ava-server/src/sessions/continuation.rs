//! 续跑编排（continuation）— goal 自动续跑的 harness 形态。
//!
//! 判定全部留在本模块（循环侧），宿主仅在钩子挂载点消费：
//! - [`GoalFollowUp::poll`]：`prepare_turn`（轮输入供给）——active goal 续跑
//!   引导，产物作为新轮输入开启新轮；
//! - [`GoalFollowUp::poll_wrapup`]：`prepare_turn` 组合链首位——预算收尾引导，
//!   收口判据简化下（插话不延续 turn）作为新轮输入供给；
//! - [`resume_continuation_prompt`]：HTTP resume 空闲拉起入口的续跑判定
//!   （与 poll 同一守卫链口径，收拢宿主侧重复）。
//!
//! 判定产出的 `goal_updated` Notice 经构造期注入的 emitter 旁路广播。
//!
//! 完成判定无独立 evaluator（对齐 codex）：模型经 `UpdateGoal(complete)` 自主
//! 标记完成，本模块只负责「active goal 是否继续推进」的守卫与引导注入。

use std::sync::Mutex;

use ava_harness::message::AgentMessage;
use ava_harness::transcript::goal::{GoalStatus, GoalStore};

use crate::goal_tool::{budget_limit_prompt, continuation_prompt};
use crate::session_run::SessionEventEmitter;

/// goal 自动续跑（harness 形态，M10c-3）：follow-up / wrapup 双通道判定——
/// 对齐 claude-code useGoalContinuation hook。
///
/// - 最近终态由 sink 写入 [`Self::observe_turn_status`]；
/// - 轮次与 token 累积由 sink 在 run 收尾经 TurnStats 投影差值写入
///   [`Self::observe_turn_stats`]（读数与 transcript 重放严格一致）；
/// - 判定产出（预算收尾 / 迁移）经构造期注入的 emitter 以 `goal_updated`
///   Notice 旁路广播。
pub(crate) struct GoalFollowUp {
    goal_store: GoalStore,
    /// 判定产出旁路广播（goal_updated Notice）。
    emit: SessionEventEmitter,
    /// 是否允许 goal 自动续跑（A3-1 T7b：butler 常驻会话为 `false`——立项
    /// 推进改由「结算信件 + 心跳」单一节奏驱动，避免与 30min 心跳竞争空烧）。
    continuation_allowed: bool,
    /// 最近一次 run 的终态（sink 写入；空串/None = 无已知终态，不触发熔断）。
    last_turn_status: Mutex<Option<String>>,
    /// budget 收尾引导只注入一次（对齐 claude-code goalBudgetPromptInjected once 语义）。
    budget_injected: Mutex<bool>,
}

impl GoalFollowUp {
    pub(crate) fn new(
        goal_store: GoalStore,
        emit: SessionEventEmitter,
        continuation_allowed: bool,
    ) -> Self {
        Self {
            goal_store,
            emit,
            continuation_allowed,
            last_turn_status: Mutex::new(None),
            budget_injected: Mutex::new(false),
        }
    }

    /// run 启动时 goal 是否 active（`max_goal_rounds` 判定；run 级快照——
    /// goal 中途完成后 follow-up 判空自然散场，不会跑满上限）。
    pub(crate) fn is_active(&self) -> bool {
        self.goal_store
            .load()
            .is_some_and(|g| g.status == GoalStatus::Active)
    }

    /// sink 写入最近终态（run 收尾；`AgentEnd.status`）。
    pub(crate) fn observe_turn_status(&self, status: &str) {
        *self
            .last_turn_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(status.to_string());
    }

    /// run 收尾的资源累积（sink 经 TurnStats 投影 before/after 视图差调用）：
    /// 轮次逐个 `increment_turns`、token `add_tokens`（达预算迁移
    /// budget_limited），有变化才落盘并广播 goal_updated。
    pub(crate) fn observe_turn_stats(&self, turns_delta: u32, tokens_delta: u64) {
        let Some(mut goal) = self.goal_store.load() else {
            return;
        };
        if goal.status != GoalStatus::Active {
            return;
        }
        let mut changed = false;
        if turns_delta > 0 {
            for _ in 0..turns_delta {
                goal.increment_turns();
            }
            changed = true;
        }
        if tokens_delta > 0 {
            changed |= goal.add_tokens(tokens_delta);
        }
        if changed {
            let _ = self.goal_store.save(&goal);
            self.emit_goal_updated(&goal);
        }
    }

    /// wrapup 收尾判定（`prepare_turn` 组合链首位）：预算耗尽时注入一次性
    /// 收尾引导——产物作为新轮输入供给（收口判据简化：插话不再延续 turn）。
    /// 错误回合/中断不收尾；once 置位后返回空。
    pub(crate) fn poll_wrapup(&self) -> Vec<AgentMessage> {
        let status = self
            .last_turn_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        if status == "interrupted" || goal_error_turn(&status) {
            return Vec::new();
        }
        if self
            .goal_store
            .load()
            .is_some_and(|g| g.status == GoalStatus::BudgetLimited)
            && !*self
                .budget_injected
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            if let Some(prompt) = budget_limit_prompt(&self.goal_store) {
                *self
                    .budget_injected
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                tracing::info!("goal 预算耗尽：注入收尾引导（wrapup，新轮输入供给）");
                return vec![AgentMessage::user_meta_text(prompt)];
            }
        }
        Vec::new()
    }

    /// follow-up 判定（`prepare_turn` 组合链末位）：续跑 →
    /// `[user_text(prompt)]`；否则空（不续跑）。预算收尾已迁
    /// [`Self::poll_wrapup`]（组合链首位），本判定只负责 active goal
    /// 的续跑引导。
    pub(crate) fn poll(&self) -> Vec<AgentMessage> {
        // ── 守卫链 ──
        // 自动续跑开关（T7b）：关掉即每轮终止（不计数、不迁移），节奏交由
        // 结算信件与心跳驱动。
        if !self.continuation_allowed {
            return Vec::new();
        }
        let status = self
            .last_turn_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        let aborted = status == "interrupted";
        let error_turn = goal_error_turn(&status);
        if error_turn && block_goal_on_turn_error(&self.goal_store, &status) {
            tracing::warn!(status = %status, "goal 因错误回合熔断，迁移 Blocked 停止自动续跑");
        }
        if aborted || error_turn {
            return Vec::new();
        }
        // goal active 守卫。
        let Some(mut goal) = self.goal_store.load() else {
            return Vec::new();
        };
        if goal.status != GoalStatus::Active {
            return Vec::new();
        }
        // 轮次上限判定（累积已由 TurnStats 投影在 run 收尾同步，此处只读闸门）。
        if goal.turns_executed >= ava_harness::transcript::goal::MAX_GOAL_TURNS {
            goal.mark_max_turns();
            let _ = self.goal_store.save(&goal);
            tracing::info!(turns = goal.turns_executed, "goal 达轮次上限，停止自动续跑");
            return Vec::new();
        }
        match continuation_prompt(&self.goal_store) {
            Some(prompt) => vec![AgentMessage::user_meta_text(prompt)],
            None => Vec::new(),
        }
    }

    /// goal_updated Notice 旁路广播（前端 GoalBar 刷新）。
    fn emit_goal_updated(&self, goal: &ava_harness::transcript::goal::GoalState) {
        (self.emit)(&crate::session_run::SessionEvent::Notice {
            kind: "goal_updated".into(),
            text: serde_json::json!(goal).to_string(),
            uuid: ava_harness::transcript::next_uuid(),
            usage: None,
        });
    }
}

/// goal 自动续跑的「错误回合」状态集（对齐 codex `on_turn_error` 熔断语义）。
/// 这些回合结束后继续注入 continuation 只会在持续性错误（provider 宕机、
/// 上下文超限、压缩失败等）下空烧轮次；命中即把 Active goal 一次性迁移
/// Blocked 并停止续跑（HTTP resume 可恢复）。`interrupted`（用户中断）单独
/// 处理：不迁移、不续跑。
const GOAL_ERROR_TURN_STATUSES: [&str; 6] = [
    "model_error",
    "prompt_too_long",
    "reactive_compact_failed",
    "hook_blocked",
    "max_turns_exceeded",
    "budget_exceeded",
];

/// 回合状态是否命中 goal 错误熔断集。
pub(crate) fn goal_error_turn(status: &str) -> bool {
    GOAL_ERROR_TURN_STATUSES.contains(&status)
}

/// 错误回合熔断：把 Active goal 一次性迁移 Blocked（`mark_turn_error`）。
///
/// 返回是否发生了迁移；goal 不存在或非 Active 时为 no-op。
pub(crate) fn block_goal_on_turn_error(store: &GoalStore, status: &str) -> bool {
    let Some(mut goal) = store.load() else {
        return false;
    };
    if !goal.mark_turn_error(&format!("turn_error: {status}")) {
        return false;
    }
    let _ = store.save(&goal);
    true
}

/// resume 空闲拉起的续跑判定（循环侧权威口径，宿主入口共用）：active 守卫 →
/// 轮次上限（`mark_max_turns` 迁移）→ continuation prompt。轮次累积由
/// TurnStats 投影在 run 收尾同步（恢复水合同源），此处只读闸门。
///
/// `continuation_allowed == false`（butler 常驻会话，T7b）直接不续跑——与
/// [`GoalFollowUp::poll`] 共用同一开关，避免「恢复后空闲」绕开自动续跑限制。
///
/// 返回 `None` = 不续跑（无 goal / 非 active / 轮次达上限已迁移 / 开关关闭）。
pub(crate) fn resume_continuation_prompt(
    store: &GoalStore,
    continuation_allowed: bool,
) -> Option<String> {
    if !continuation_allowed {
        return None;
    }
    let mut goal = store.load()?;
    if goal.status != GoalStatus::Active {
        return None;
    }
    if goal.turns_executed >= ava_harness::transcript::goal::MAX_GOAL_TURNS {
        goal.mark_max_turns();
        let _ = store.save(&goal);
        tracing::info!(turns = goal.turns_executed, "goal 达轮次上限，恢复后不续跑");
        return None;
    }
    continuation_prompt(store)
}

#[cfg(test)]
#[path = "continuation_tests.rs"]
mod tests;
