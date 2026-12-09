//! TurnStats 投影：result item 的轮次与锚点口径 token 累积折叠。

use serde::{Deserialize, Serialize};

use ava_harness::transcript::projection::{ProjectionKey, SessionHeader, SessionProjection};
use ava_harness::transcript::TranscriptItem;

/// TurnStats 投影的消费方视图：goal 资源闸门的读数形状。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStatsView {
    /// 已执行轮次（每条 result item 计 1，与 transcript 重放严格一致）。
    pub turns_executed: u32,
    /// 锚点口径 token 累积（相邻 result item 的占用差值饱和累加）。
    pub tokens_used: u64,
}

/// TurnStats 投影的折叠中间态：视图字段 + fold 内部锚点（不进视图）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStatsState {
    pub turns_executed: u32,
    pub tokens_used: u64,
    /// 上一条带 usage 的 result item 的 `used_tokens`（锚点）。
    pub last_anchor_tokens: Option<u32>,
}

/// 轮次与 token 累积统计投影：折叠 result item 的事件载荷。
///
/// 语义：每条 result item 即一次已执行回合（`turns_executed` +1，与
/// transcript 重放严格一致）；token 累积取相邻 result item 的
/// `context_usage.used_tokens` 锚点差值（载荷来源即
/// `estimate_context_tokens` 锚点口径的落盘测量）。压缩边界后占用回落，
/// `saturating_sub` 使增量归零并重置锚点——从低水位继续累加（锚点续算）。
/// 无 usage 的 result 只计轮次不动锚点；非 result 事件不改状态。
pub struct TurnStatsProjection;

impl SessionProjection for TurnStatsProjection {
    const KEY: ProjectionKey = ProjectionKey::TurnStats;
    const STATE_VERSION: u32 = 1;
    type State = TurnStatsState;
    type View = TurnStatsView;

    fn init(_header: &SessionHeader) -> Self::State {
        TurnStatsState::default()
    }

    fn apply(state: &mut Self::State, item: &TranscriptItem) {
        if item.item_type != "result" {
            return;
        }
        state.turns_executed = state.turns_executed.saturating_add(1);
        let Some(usage) = &item.context_usage else {
            return;
        };
        // 首个锚点（无前序 result）整段占用计入：首个回合的输入（全量
        // prompt）+ 输出 ≈ 落盘占用，与逐调用计账口径同量级。
        let anchor = state.last_anchor_tokens.unwrap_or(0);
        state.tokens_used += u64::from(usage.used_tokens.saturating_sub(anchor));
        state.last_anchor_tokens = Some(usage.used_tokens);
    }

    fn view(state: &Self::State) -> Self::View {
        TurnStatsView {
            turns_executed: state.turns_executed,
            tokens_used: state.tokens_used,
        }
    }
}

#[cfg(test)]
#[path = "turn_stats_tests.rs"]
mod tests;
