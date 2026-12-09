//! ContextUsage 投影：result item 的 whole-value 上下文占用折叠。

use ava_harness::transcript::projection::{ProjectionKey, SessionHeader, SessionProjection};
use ava_harness::transcript::{TranscriptContextUsage, TranscriptItem};

/// 上下文占用投影：折叠 result item 携带的 whole-value usage 快照。
///
/// 语义：每个 result item 的 `context_usage` 是「回合结束时」的完整三元组
/// （used/max/percent 整体落盘），直接整体替换状态，不做增量合并；非
/// result 事件与无 usage 的 result 均不改状态。视图形状与
/// `GET /v1/sessions/{id}/context-usage` 的既有对外契约一致
/// （`None` = 无任何快照）。
pub struct ContextUsageProjection;

impl SessionProjection for ContextUsageProjection {
    const KEY: ProjectionKey = ProjectionKey::ContextUsage;
    const STATE_VERSION: u32 = 1;
    type State = Option<TranscriptContextUsage>;
    type View = Option<TranscriptContextUsage>;

    fn init(_header: &SessionHeader) -> Self::State {
        None
    }

    fn apply(state: &mut Self::State, item: &TranscriptItem) {
        if item.item_type == "result" {
            if let Some(usage) = &item.context_usage {
                *state = Some(*usage);
            }
        }
    }

    fn view(state: &Self::State) -> Self::View {
        *state
    }
}

#[cfg(test)]
#[path = "context_usage_tests.rs"]
mod tests;
