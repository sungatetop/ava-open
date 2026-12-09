//! runtime-context 快照投影（slot replace 语义，对齐 dsh
//! `runtime-context.ts` 的 `RuntimeContextProjection`）。
//!
//! 快照型系统状态（goal/todo/memory/skills）不走提醒总线的追加式注入，而是
//! surface 上**同 slot 唯一的可替换节点**：
//! - 内容变化 → [`SlotProjector::drain`] 产出新快照节点，由 runner 在 preStep
//!   确定性边界照常追加落盘（全史只追加不变）。「同 slot 唯一」由视图层投影
//!   保证——server 压缩视图隐藏同 slot 旧节点（模型可见性等价 dsh 的
//!   replace-in-place），meter 以 `Replace{seq,seq,0}` 清零旧价（与压缩
//!   Replace 事件同构，账本/重放天然同步）；
//! - 内容不变 → 不产节点（digest 去重即文本等值判定，避免无谓 KV 前缀分叉）；
//! - 内容清空 → 产出 per-kind CLEARED 标记（先前快照不再适用的显式声明，
//!   对齐 dsh `CLEARED` 常量的 slot 化）；
//! - 压缩折叠旧节点 → [`SlotProjector::note_folded`] 将被覆盖的 retained 置
//!   Gone，下个 preStep drain 自动重建——「状态不死」由机制保证，压缩后的
//!   rebaseline 补丁不再需要。
//!
//! retained 三态对齐 dsh：`Never`（从未有过，slot 不在状态表）/ `Gone`（曾有
//! 但已被折叠替换）/ `Live { seq, text }`（当前在面节点）。`seq` 为全史
//! vector 稳定索引：runner 保证 drain 产出紧随 `next_seq` 连续 append，坐标
//! 系成立；全史只追加，seq 比较永久有效。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::tools::wrap_slot_reminder;
use futures_util::future::BoxFuture;

use crate::message::AgentMessage;
use crate::reminder::ReminderKind;

/// slot 快照源端口（server 实现；形态对齐 [`crate::reminder::ReminderSource`]）。
///
/// 每次调用返回注册 kind 的**当前完整内容**：`Some(text)` = 当前快照，`None`
/// = 当前为空（触发 CLEARED 标记或保持静默）。内容上界由实现方自界（如
/// memory 行预算），投影不做二次截断。
pub type SlotSnapshotSource = Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// 单 slot 的 retained 状态（对齐 dsh 三态 `undefined / null / {seq, text}`）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum SlotState {
    /// 曾有快照但已被折叠替换（压缩/交接边界覆盖其 seq）。
    Gone,
    /// 当前在面节点：全史 seq + 节点文本（快照内容或 CLEARED 标记）。
    Live { seq: u64, text: String },
}

/// CLEARED 标记文本（per-kind slot 化的 dsh `CLEARED` 常量）。
fn cleared_body(slot: &str) -> String {
    format!("Current {slot} context: none. Earlier {slot} snapshots no longer apply.")
}

/// runtime-context 快照投影器：per-slot retained 状态机 + 源轮询。
///
/// 装配于会话级（跨 run 存活）；`drain` 仅由 runner 在 preStep 确定性边界调用，
/// `note_folded` 仅由压缩策略在边界提交时调用——两者同属循环任务且嵌套单向
/// （strategy 锁 → 本锁，无反向），std Mutex 足够。
pub struct SlotProjector {
    sources: Vec<(ReminderKind, SlotSnapshotSource)>,
    state: Mutex<HashMap<ReminderKind, SlotState>>,
}

impl SlotProjector {
    /// 以源集构造（元组序即产出序；建议按 [`ReminderKind`] 声明序=优先级注册）。
    pub fn new(sources: Vec<(ReminderKind, SlotSnapshotSource)>) -> Self {
        Self {
            sources,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// preStep 快照投影：轮询全部源，按 retained 状态机产出需要追加的消息。
    ///
    /// `next_seq` = 调用点的 `context.messages.len()`——产出消息由 runner 紧随
    /// 其后连续 append（公告 + 落盘），故第 i 条产出的全史 seq = `next_seq + i`。
    /// 产出为 slot 包裹的 meta user 消息（`<system-reminder slot="…">`）。
    pub async fn drain(&self, next_seq: u64) -> Vec<AgentMessage> {
        // 先无锁轮询全部源（源内部走异步 IO），再短临界区折状态——锁不跨 await。
        let mut polled = Vec::with_capacity(self.sources.len());
        for (kind, source) in &self.sources {
            polled.push((*kind, source().await));
        }

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = Vec::new();
        for (kind, current) in polled {
            let slot = kind.as_str();
            // dsh project() 语义：空内容的节点文本为 CLEARED 标记。
            let node_text = current.clone().unwrap_or_else(|| cleared_body(slot));
            let emit = match state.get(&kind) {
                // Never：仅非空首份产出（空会话不产 CLEARED 噪声）。
                None => current.is_some(),
                // Live：内容不变不产节点（digest 去重）。
                Some(SlotState::Live { text, .. }) => *text != node_text,
                // Gone：重建 / 重标记（即使同文——旧节点已被折叠替换）。
                Some(SlotState::Gone) => true,
            };
            if !emit {
                continue;
            }
            let seq = next_seq + out.len() as u64;
            out.push(AgentMessage::user_meta_text(wrap_slot_reminder(slot, &node_text)));
            state.insert(kind, SlotState::Live { seq, text: node_text });
        }
        out
    }

    /// 压缩折叠通知：全史 `[0, upto_seq)` 已被边界替换（压缩/交接提交时由
    /// strategy 调用）。retained seq 落入折叠段的 slot 置 Gone，下个 drain 重建。
    pub fn note_folded(&self, upto_seq: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in state.values_mut() {
            if let SlotState::Live { seq, .. } = slot {
                if *seq < upto_seq {
                    *slot = SlotState::Gone;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "runtime_context_tests.rs"]
mod tests;
