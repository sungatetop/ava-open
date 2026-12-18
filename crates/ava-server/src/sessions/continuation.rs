//! 续跑编排（continuation）— goal 自动续跑的 harness 形态。
//!
//! 对齐 dsh goal-round-driver 的 idle 拉起形态：
//! - **独立请求序列**：每轮续跑是 idle 收尾后拉起的独立 run（对齐
//!   `startsRequestSeries`），删除 run 内 poll 注入路径；主输入为带 goal
//!   source 的 `<goal_round>` 用户消息（落盘保留历史，前端渲染「继续目标」
//!   卡片），落盘即准入——`rounds_started` 由 fold 据该类消息派生精确 +1，
//!   人类轮次天然不计数。
//! - **预留/准入栅栏**：拉起前预留 `round = rounds_started + 1`；run 实际
//!   开跑（装配成功 + 主输入落盘）才准入；预留作废（run 未开跑 / 装配失败）
//!   不落事件不跳号（对齐 `validReservation` 双校验语义）。
//! - **竞争让行**（competingQueued）：follow-up / steering 队列非空时人类
//!   输入优先，goal 让行到下次 idle（顺序由 run 收尾 pull-up 的裁定链保证：
//!   队列条目先消费，队列空才轮到 goal 判定）；用户中断（keepInbox）同样
//!   不自动续跑。
//! - **耗尽熔断**：`rounds_started >= max_goal_rounds` → 服务层
//!   `block(code='round-limit')` 持久事件，提示用户 edit 提上限后 resume；
//!   错误回合收尾 → `block(code='turn-error')`（持续性错误下继续拉起只会
//!   空烧轮次，对齐 codex `on_turn_error`）。
//!
//! 资源闸门只有轮次上限（对齐 dsh「round cap, not resource budget」）；token
//! 遥测由 transcript 层承担，不入 goal 权威状态。

use std::sync::Mutex;

use ava_harness::transcript::goal::{GoalBlockCode, GoalPhase, GoalStore};

use ava_harness::transcript::goal_service;
use crate::session_run::{GoalRoundInput, RunInput, RunSource, SessionEventEmitter};

/// goal 自动续跑（idle 拉起形态）：判定与熔断——
///
/// - run 终态由 sink 写入 [`Self::observe_turn_status`]（熔断 / 中断让行判定
///   输入），run 起始经 [`Self::reset_turn_status`] 清空（跨 run 不残留）；
/// - 拉起判定统一走 [`Self::decide_pull`]（run 收尾 pull-up / 常驻 driver
///   外层 claim / HTTP resume 共用守卫链）；
/// - 判定产出的 goal 状态变更（熔断迁移）经构造期注入的 emitter 以
///   `goal_updated` Notice 旁路广播。
pub(crate) struct GoalFollowUp {
    goal_store: GoalStore,
    /// 判定产出旁路广播（goal_updated Notice）。
    emit: SessionEventEmitter,
    /// 是否允许 goal 自动续跑（A3-1 T7b：butler 常驻会话为 `false`——立项
    /// 推进改由「结算信件 + 心跳」单一节奏驱动，避免与 30min 心跳竞争空烧）。
    continuation_allowed: bool,
    /// 最近一次 run 的终态（sink 写入；空串/None = 无已知终态，不触发熔断）。
    last_turn_status: Mutex<Option<String>>,
}

/// idle 拉起判定产出（预留/准入栅栏的判定半边）。
#[derive(Debug)]
pub(crate) enum GoalPullDecision {
    /// 拉起续跑轮：携带预留（goal_id + `round = rounds_started + 1`）与
    /// `<goal_round>` 提示。预留仅在 run 实际开跑并落盘主输入后准入生效。
    Continue {
        goal_id: String,
        round: u32,
        prompt: String,
    },
    /// 不拉起：无 goal / 非 active / 开关关闭 / 用户中断让行 / 竞争让行 /
    /// 轮次或错误熔断（熔断迁移已在判定内持久化）。
    Yield,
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
        }
    }

    /// sink 写入最近终态（run 收尾；`AgentEnd.status`）。
    pub(crate) fn observe_turn_status(&self, status: &str) {
        *self
            .last_turn_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(status.to_string());
    }

    /// run 起始重置「上一 run 终态」（`begin_run` 调用）。
    ///
    /// `last_turn_status` 跨 run 共享同一个 `GoalFollowUp` 实例，若不在 run
    /// 起始清空，新 run 的收尾判定读到的仍是上一 run 的终态：用户中断过一次
    /// 后，再新建目标的首个 run 会因残留 `interrupted` 永不续跑（实测）。
    pub(crate) fn reset_turn_status(&self) {
        *self
            .last_turn_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// idle 收尾拉起判定（run 收尾 pull-up / 常驻 driver 外层 claim / HTTP
    /// resume 共用守卫链）。
    ///
    /// `last_status`：`None` = 无已知终态（HTTP resume 等显式拉起，不依赖
    /// 上一 run 终态）；`Some("interrupted")` = 用户中断（让行，keepInbox）；
    /// 命中错误回合集则先持久熔断再让行。
    pub(crate) fn decide_pull(&self, last_status: Option<&str>) -> GoalPullDecision {
        // 自动续跑开关（T7b）：关掉即不拉起（不熔断、不迁移）。
        if !self.continuation_allowed {
            return GoalPullDecision::Yield;
        }
        // 用户中断让行（keepInbox 语义）：中断后不自动续跑，留给用户下一步
        // 动作消费。
        if last_status.is_some_and(|status| status == "interrupted") {
            return GoalPullDecision::Yield;
        }
        // 错误回合熔断：持续性错误（provider 宕机、上下文超限、压缩失败等）
        // 下继续拉起只会空烧轮次，命中即持久迁移 Blocked。
        if let Some(status) = last_status {
            if goal_error_turn(status) {
                if block_goal_on_turn_error(&self.goal_store, status) {
                    tracing::warn!(status = %status, "goal 因错误回合熔断，迁移 Blocked 停止自动续跑");
                    self.broadcast_current();
                }
                return GoalPullDecision::Yield;
            }
        }
        // legacy v:1 流先 seed 迁移（幂等），再读 v:2 折叠视图。
        let Ok(Some(snapshot)) = goal_service::goal_view(&self.goal_store) else {
            return GoalPullDecision::Yield;
        };
        if snapshot.phase != GoalPhase::Active {
            return GoalPullDecision::Yield;
        }
        let rounds = self
            .goal_store
            .fold()
            .map(|fold| fold.rounds_started())
            .unwrap_or(0);
        // 轮次耗尽（rounds 由 goal source 消息派生，人类轮次不计数）：持久
        // block(round-limit)，提示用户 edit 提上限后 resume（对齐 dsh round-cap）。
        if rounds >= snapshot.max_goal_rounds {
            match goal_service::block_goal(
                &self.goal_store,
                GoalBlockCode::round_limit(),
                &format!(
                    "已连续自主推进 {rounds} 轮，达到轮次上限（{}/{}）。可编辑目标提高上限后恢复。",
                    rounds, snapshot.max_goal_rounds
                ),
                Some(&snapshot.goal_ref()),
            ) {
                Ok(_) => {
                    tracing::info!(
                        rounds,
                        max = snapshot.max_goal_rounds,
                        "goal 达轮次上限，持久迁移 Blocked 并停止自动续跑"
                    );
                    self.broadcast_current();
                }
                Err(err) => {
                    tracing::warn!(error = %err, "goal 轮次耗尽熔断被拒（CAS 竞态让行），本轮不拉起");
                }
            }
            return GoalPullDecision::Yield;
        }
        // 预留 round = rounds_started + 1：run 实际开跑并落盘主输入才准入；
        // 拉起被取消/竞争失败 → 预留作废，不落事件不跳号（下次 idle 重新
        // 预留同号，对齐 dsh validReservation 双校验语义）。
        GoalPullDecision::Continue {
            goal_id: snapshot.id.to_string(),
            round: rounds + 1,
            prompt: goal_round_prompt(&snapshot.objective, rounds + 1, snapshot.max_goal_rounds),
        }
    }

    /// run 收尾后的判定（读 sink 写入的本 run 终态）。
    pub(crate) fn decide_pull_after_run(&self) -> GoalPullDecision {
        let status = self
            .last_turn_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.decide_pull(status.as_deref())
    }

    /// goal_updated Notice 旁路广播（前端 GoalBar 刷新）。
    fn emit_goal_updated(&self, goal_json: String) {
        (self.emit)(&crate::session_run::SessionEvent::Notice {
            kind: "goal_updated".into(),
            text: goal_json,
            uuid: ava_harness::transcript::next_uuid(),
            usage: None,
        });
    }

    /// 广播当前 goal 快照（前端 GoalBar 刷新）：熔断迁移后与 run 收尾
    /// （覆盖工具路径的状态变更）调用。
    pub(crate) fn broadcast_current(&self) {
        if let Ok(Some(goal)) = goal_service::goal_view(&self.goal_store) {
            self.emit_goal_updated(serde_json::json!(goal).to_string());
        }
    }
}

/// goal 续跑 run 输入构造：`<goal_round>` 提示作为主输入（正式 user 消息，
/// 非 meta 注入），`RunSource::Goal` + goal 轮预留随行——装配成功即登记落盘
/// 槽，主输入落盘带 `TranscriptSource::Goal`（落盘即准入）。
pub(crate) fn goal_round_run_input(
    decision: &GoalPullDecision,
) -> Option<RunInput> {
    let GoalPullDecision::Continue {
        goal_id,
        round,
        prompt,
    } = decision
    else {
        return None;
    };
    Some(RunInput {
        content: vec![ava_providers::InputContentBlock::Text { text: prompt.clone() }],
        source: RunSource::Goal,
        goal_round: Some(GoalRoundInput {
            goal_id: goal_id.clone(),
            round: *round,
        }),
        ..RunInput::default()
    })
}

/// `<goal_round>` 续跑提示（对齐 dsh 续跑提示形态：Objective JSON 引用 +
/// `Round: n/max` + 工作指令；作为普通 user 消息落盘，前端渲染为「继续目标」
/// 卡片）。
pub(crate) fn goal_round_prompt(objective: &str, round: u32, max_goal_rounds: u32) -> String {
    let objective_json = serde_json::to_string(objective).unwrap_or_else(|_| format!("{objective:?}"));
    format!(
        "<goal_round>\n\
         Objective: {objective_json}\n\
         Round: {round}/{max_goal_rounds}\n\n\
         Continue working toward the active goal. If the goal is already achieved, call UpdateGoal(complete) immediately instead of continuing. If you are genuinely blocked, call UpdateGoal(blocked) with a stable short code and a human-readable message instead of guessing.\n\n\
         Completion Audit: before finishing, re-read the objective and verify every part is actually done - verified, not assumed. If anything is unverified, keep working instead of declaring completion.\n\n\
         Blocked Audit: before declaring blocked, attempt at least one alternative approach (different tool, different input shape, smaller subtask). Only report blocked when no plausible path forward exists.\n\
         </goal_round>"
    )
}

/// goal 自动续跑的「错误回合」状态集（对齐 codex `on_turn_error` 熔断语义）。
/// 这些回合结束后继续拉起续跑只会在持续性错误（provider 宕机、上下文超限、
/// 压缩失败等）下空烧轮次；命中即把 Active goal 持久迁移 Blocked 并停止续跑
/// （HTTP resume 可恢复）。`interrupted`（用户中断）单独处理：不迁移、不拉起。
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

/// 错误回合熔断：把 Active goal 持久迁移 Blocked（服务层 `block_goal`，
/// `code='turn-error'`）。返回是否发生了迁移；goal 不存在或非 Active 时为
/// no-op（CAS 竞态下返回 false，让行下次判定）。
fn block_goal_on_turn_error(store: &GoalStore, status: &str) -> bool {
    let Ok(Some(snapshot)) = goal_service::goal_view(store) else {
        return false;
    };
    if snapshot.phase != GoalPhase::Active {
        return false;
    }
    goal_service::block_goal(
        store,
        GoalBlockCode::turn_error(),
        &format!("turn_error: {status}"),
        Some(&snapshot.goal_ref()),
    )
    .is_ok()
}

#[cfg(test)]
#[path = "continuation_tests.rs"]
mod tests;
