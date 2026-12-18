//! v:1 旧目标 payload（crate 内部，仅供迁移 seed 解析）。
//!
//! 权威源已收敛为 v:2 事件流（父模块 `GoalSnapshot` + fold/commit）；本模块
//! 只剩历史数据的两件事：
//! 1. 解析会话语流里的 v:1 `GoalState` JSON payload / `null` tombstone；
//! 2. 作为工作区级旧 `goal.json` 的反序列化目标。
//!
//! 旧计账模型（tokens / 耗时 / disarm / 连续阻塞阈值）已随 v:2 拆除，本模块
//! 不再提供任何读写方法。

use serde::{Deserialize, Serialize};

/// v:1 最大延续轮次（seed 时作为 v:2 `max_goal_rounds` 取值）。
pub(crate) const MAX_GOAL_TURNS: u32 = 150;

/// v:1 目标状态六态（`Disarmed` 是进程本地激活态，不入 v:2 流）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GoalStatus {
    Active,
    Paused,
    Blocked,
    MaxTurns,
    Disarmed,
    Complete,
}

/// v:1 目标持久化形态（只读；未知字段被 serde 忽略）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GoalState {
    pub(crate) objective: String,
    pub(crate) status: GoalStatus,
    #[serde(default)]
    pub(crate) last_block_reason: Option<String>,
}

/// 投影 goal_change payload：`null` = 已清除，其余反序列化为 [`GoalState`]。
pub(crate) fn project_goal_payload(payload: &str) -> Option<GoalState> {
    if payload == "null" {
        return None;
    }
    serde_json::from_str(payload).ok()
}

#[cfg(test)]
#[path = "goal_legacy_tests.rs"]
mod tests;
