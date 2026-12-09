//! 模式变更 notice 载荷与水合（对齐 dsh plan/mode 日志事件机制）。
//!
//! 两轴（审批档位 [`ApprovalTier`] + 工作流状态 [`WorkflowState`]）的每次
//! 变更都成对记录为 `kind = "mode_changed"` 的 notice：transcript 落盘
//! （进程重启后状态水合的唯一事实源）+ `SessionEvent::Notice` 广播（前端
//! 状态同步）。`SessionEvent::Notice` 无独立 meta 字段，载荷以 JSON 编码进
//! text（沿用 compacted notice 的 payload-in-text 先例）：
//!
//! ```json
//! {"workflow":"plan","tier":"auto"}
//! ```
//!
//! 聊天渲染侧按 kind 静默过滤（不生成消息气泡），仅驱动状态。

use std::sync::{Arc, Mutex, PoisonError};

use ava_harness::transcript::{next_uuid, Session, TranscriptBlock, TranscriptItem};

use crate::session_run::{SessionBroadcast, SessionEvent};

use super::{ApprovalTier, SessionModeState, WorkflowState};

/// mode_changed notice 的 kind（transcript `subtype` / Notice 事件 `kind` 同源）。
pub const MODE_CHANGED_KIND: &str = "mode_changed";

/// mode_changed 载荷（serde 依赖两轴枚举的 snake_case 形态，与 `as_str` 一致）。
#[derive(Debug, serde::Deserialize)]
struct ModeChangePayload {
    workflow: WorkflowState,
    tier: ApprovalTier,
}

/// 构造 mode_changed notice 的 text 载荷（JSON 编码两轴）。
pub fn mode_change_text(workflow: WorkflowState, tier: ApprovalTier) -> String {
    serde_json::json!({ "workflow": workflow.as_str(), "tier": tier.as_str() }).to_string()
}

/// 解析 mode_changed notice 的 text 载荷（`None` = 非法/缺字段/未知枚举值，
/// 水合时跳过该条记录）。
pub fn parse_mode_change(text: &str) -> Option<(WorkflowState, ApprovalTier)> {
    let payload: ModeChangePayload = serde_json::from_str(text).ok()?;
    Some((payload.workflow, payload.tier))
}

/// 从 transcript items 倒序水合最近一次模式变更（`None` = 无记录或记录全部
/// 损坏；损坏记录被跳过，回退到更早的有效记录）。
pub fn hydrate_from_items(items: &[TranscriptItem]) -> Option<(WorkflowState, ApprovalTier)> {
    items.iter().rev().find_map(|item| {
        if item.item_type != "notice" || item.subtype.as_deref() != Some(MODE_CHANGED_KIND) {
            return None;
        }
        let content = &item.message.as_ref()?.content;
        content.iter().find_map(|block| match block {
            TranscriptBlock::Text { text } => parse_mode_change(text),
            _ => None,
        })
    })
}

/// 成对记录模式变更：快照两轴 → transcript notice 落盘 + `SessionEvent::Notice`
/// 广播（uuid 同源；落盘失败仅告警，不影响调用方流程）。
pub(crate) fn record_mode_change(
    state: &SessionModeState,
    transcript: &Arc<Mutex<Session>>,
    broadcast: &SessionBroadcast,
    session_id: &str,
) {
    let (workflow, tier) = (state.workflow(), state.tier());
    let text = mode_change_text(workflow, tier);
    let uuid = next_uuid();
    if let Err(e) = transcript
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .append_notice(&uuid, MODE_CHANGED_KIND, &text)
    {
        tracing::warn!(session = %session_id, error = %e, "mode change notice append failed");
    }
    broadcast(
        session_id,
        &SessionEvent::Notice {
            uuid,
            kind: MODE_CHANGED_KIND.to_string(),
            text,
            usage: None,
        },
    );
}

#[cfg(test)]
#[path = "mode_sync_tests.rs"]
mod tests;
