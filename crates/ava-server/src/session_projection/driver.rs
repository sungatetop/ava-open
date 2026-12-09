//! 会话投影驱动器：订阅 transcript append 观察者，逐事件折叠派生视图并维护
//! 水位（对齐 dsh session-projection 的「框架独占驱动」侧）。
//!
//! 驱动器只拥有调度（何时折叠），折叠规则全在 [`SessionProjection`] 实现；
//! `PartialEq` 比较实现发布抑制——视图未变化即不重复发布（Phase 3 ws 消费）。

use ava_harness::transcript::projection::{
    ProjectionDelta, ProjectionKey, ProjectionSnapshot, SessionHeader, SessionProjection,
};
use ava_harness::transcript::TranscriptItem;

use super::units::context_usage::ContextUsageProjection;
use super::units::turn_stats::TurnStatsProjection;

/// ContextUsage 投影的折叠中间态。
type ContextUsageState = <ContextUsageProjection as SessionProjection>::State;
/// ContextUsage 投影的消费方视图。
type ContextUsageView = <ContextUsageProjection as SessionProjection>::View;
/// TurnStats 投影的折叠中间态。
type TurnStatsState = <TurnStatsProjection as SessionProjection>::State;
/// TurnStats 投影的消费方视图。
type TurnStatsView = <TurnStatsProjection as SessionProjection>::View;

/// 单会话投影驱动器：水位 + 各投影单元状态的运行期容器。
///
/// 与 transcript 实例同生命周期：装配期创建并注册为 `Session::append`
/// 观察者（挂在 `SessionRunHandle` 上）；冷恢复路径先 `replay` 既有 items
/// 水合到当前水位，再进入增量折叠。
pub struct SessionProjectionDriver {
    /// 会话不可变头（投影 init 输入；Phase 1 投影均不消费）。
    #[allow(dead_code)]
    header: SessionHeader,
    /// 水位：已折叠的 transcript 行数（`TranscriptItem` 无 seq 字段，
    /// 以 `items.len()` 即 JSONL 行数为准；消费方缓存按 `as_of_seq ≤ 行数`
    /// 校验，不匹配即全量重放）。
    as_of_seq: u64,
    /// ContextUsage 投影状态（上下文占用 pill 的读面来源）。
    context_usage: ContextUsageState,
    /// TurnStats 投影状态（goal 资源闸门读数来源：轮次 + 锚点口径 token）。
    turn_stats: TurnStatsState,
    /// 最近一次发布的 ContextUsage 视图（`None` = 尚未发布过）。
    last_context_usage: Option<ContextUsageView>,
    /// 最近一次发布的 TurnStats 视图（`None` = 尚未发布过）。
    last_turn_stats: Option<TurnStatsView>,
}

impl SessionProjectionDriver {
    /// 新建驱动器（状态全部从投影 `init` 初始化，水位归零）。
    pub fn new(header: SessionHeader) -> Self {
        Self {
            context_usage: ContextUsageProjection::init(&header),
            turn_stats: TurnStatsProjection::init(&header),
            header,
            as_of_seq: 0,
            last_context_usage: None,
            last_turn_stats: None,
        }
    }

    /// 水合重放：把既有 items 折叠到当前水位（冷恢复路径）。
    ///
    /// 逐条走 `on_append`（与增量折叠同一代码路径，保证水合结果与
    /// 逐事件折叠严格一致）；产出的 delta 在水合期被丢弃（装配期无
    /// 消费者在线，baseline 由装配后的快照整体下发）。
    pub fn replay(&mut self, items: &[TranscriptItem]) {
        for item in items {
            self.on_append(item);
        }
    }

    /// append 观察者入口：折叠单条事件，返回本次发布的投影增量（Phase 3
    /// ws 消费——逐键 whole-value delta + 水位；视图未变的键不发布）。
    ///
    /// 语义：每个键的首次折叠总是发布（baseline 前的兜底增量），其后与最近
    /// 一次发布的视图比较，相同即抑制；首个事件的产出恰为两键初值增量
    /// （活跃会话连接建立前已折叠的部分由 baseline 快照整体对齐）。
    pub fn on_append(&mut self, item: &TranscriptItem) -> Vec<ProjectionDelta> {
        ContextUsageProjection::apply(&mut self.context_usage, item);
        TurnStatsProjection::apply(&mut self.turn_stats, item);
        self.as_of_seq += 1;
        let mut deltas = Vec::new();
        let cu = ContextUsageProjection::view(&self.context_usage);
        if self.last_context_usage.as_ref() != Some(&cu) {
            let value = serde_json::to_value(cu).unwrap_or_default();
            self.last_context_usage = Some(cu);
            deltas.push(ProjectionDelta {
                key: ProjectionKey::ContextUsage,
                as_of_seq: self.as_of_seq,
                value,
            });
        }
        let ts = TurnStatsProjection::view(&self.turn_stats);
        if self.last_turn_stats.as_ref() != Some(&ts) {
            let value = serde_json::to_value(ts).unwrap_or_default();
            self.last_turn_stats = Some(ts);
            deltas.push(ProjectionDelta {
                key: ProjectionKey::TurnStats,
                as_of_seq: self.as_of_seq,
                value,
            });
        }
        deltas
    }

    /// 上下文占用投影快照（对齐 `/context-usage` 兜底路径的读取口径；
    /// `None` = 无任何已落盘 usage）。
    pub fn context_usage_view(&self) -> ContextUsageView {
        ContextUsageProjection::view(&self.context_usage)
    }

    /// TurnStats 投影快照（goal 资源闸门的读数来源：会话级轮次与锚点口径
    /// token 累积；消费方按 before/after 视图差提取单 run 增量）。
    pub fn turn_stats_view(&self) -> TurnStatsView {
        TurnStatsProjection::view(&self.turn_stats)
    }

    /// 当前水位（已折叠的 transcript 行数）。
    pub fn as_of_seq(&self) -> u64 {
        self.as_of_seq
    }

    /// 投影基线快照（Phase 3 ws `projection_baseline` 帧的下发源）：全投影
    /// 整体值 + 当前水位（无值投影序列化为 null）。
    pub fn snapshot(&self) -> ProjectionSnapshot {
        let mut values = std::collections::BTreeMap::new();
        values.insert(
            ProjectionKey::ContextUsage,
            serde_json::to_value(ContextUsageProjection::view(&self.context_usage))
                .unwrap_or_default(),
        );
        values.insert(
            ProjectionKey::TurnStats,
            serde_json::to_value(TurnStatsProjection::view(&self.turn_stats)).unwrap_or_default(),
        );
        ProjectionSnapshot {
            as_of_seq: self.as_of_seq,
            values,
        }
    }
}

#[cfg(test)]
#[path = "driver_tests.rs"]
mod tests;
