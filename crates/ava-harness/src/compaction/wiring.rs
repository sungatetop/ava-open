//! 压缩落盘接线（宿主复用层）。
//!
//! `session_run/compaction.rs` 的 persist 回调仅做 transcript notice 落盘（uuid
//! 随 `compaction_summary` 事件同源下发，实时广播由事件流承担——Notice{compacted}
//! 广播已退役，设计 §6.5）；子代理宿主等调用方共享同一落盘语义。两层共享同一
//! [`append_compaction_notice`]，保证 notice 结构（`kind="compacted"` + payload
//! JSON）单点维护。

use std::sync::{Arc, Mutex};

use crate::transcript::{Session, next_uuid};

use super::{
    MeterEvent, PersistFn, PersistedCompaction, PersistedContextSwitch, SurfacePersistFn,
};

/// 压缩边界 transcript notice 落盘，返回 notice uuid（随 `compaction_summary`
/// 事件同源下发，live 分隔线 / 重读投影对键）。落盘失败静默容忍（不阻断调用方主流程）。
pub fn append_compaction_notice(transcript: &Mutex<Session>, payload: &PersistedCompaction) -> String {
    let uuid = next_uuid();
    let text = serde_json::to_string(payload).unwrap_or_default();
    let _ = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .append_notice(&uuid, "compacted", &text);
    uuid
}

/// 压缩 bracket 落盘（`kind="compaction_start" | "compaction_end"`，设计 §6.5）：
/// 无论 outcome 配对成对写入（未闭合 bracket 在会话 fork/seed 时识别为已终结
/// 生命周期）；隐藏审计记录——前端 isHiddenNoticeKind 过滤，不进消息流。
/// 落盘失败静默容忍（不阻断事件流）。
pub fn append_compaction_bracket(transcript: &Mutex<Session>, kind: &str, text: &str) {
    let uuid = next_uuid();
    let _ = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .append_notice(&uuid, kind, text);
}

/// 压缩失败/中止的**可见**终态 notice 落盘（`kind="compact_failed" |
/// "compaction_cancelled"`，对齐 dsh `command/done{error}`：失败反馈本身
/// 持久化）。live 端由 `compaction_end` 事件就地转终态，reload 端靠本 notice
/// 重建分隔线——此前失败仅落隐藏 bracket，刷新后失败反馈丢失、只剩孤立的
/// 用户 `/compact` 气泡（live/reload 渲染不一致）。
///
/// 返回 notice uuid（随 `compaction_end` 事件同源下发，两侧对键去重）。
/// 落盘失败静默容忍（不阻断事件流，退回 live-only 反馈）。
pub fn append_compaction_outcome_notice(
    transcript: &Mutex<Session>,
    kind: &str,
    text: &str,
) -> String {
    let uuid = next_uuid();
    let _ = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .append_notice(&uuid, kind, text);
    uuid
}

/// 整窗切换 notice 落盘（`kind="new_context"`，设计 §5.3），返回 notice uuid
/// （session_run 钩子以同一 uuid 广播 Notice，保持「落盘 + 广播」成对语义）。
/// 落盘失败静默容忍（不阻断调用方主流程）。
pub fn append_context_switch_notice(
    transcript: &Mutex<Session>,
    payload: &PersistedContextSwitch,
) -> String {
    let uuid = next_uuid();
    let text = serde_json::to_string(payload).unwrap_or_default();
    let _ = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .append_notice(&uuid, "new_context", &text);
    uuid
}

/// 纯落盘 [`PersistFn`] 工厂：无会话事件流的宿主（子代理 sidechain）直接使用。
pub fn persist_to_transcript(transcript: Arc<Mutex<Session>>) -> PersistFn {
    Arc::new(move |payload: &PersistedCompaction| append_compaction_notice(&transcript, payload))
}

/// surface 事件批落盘（F 阶段，观测 = 会话日志的纯投影）：meter 事件序化为
/// `surface_event` notice（log-only——历史重建跳过 Notice 不进模型上下文；
/// 读侧按 `subtype == "surface_event"` 反扫重放恢复账本）。落盘失败静默容忍
/// （观测事件不阻断调用方主流程）。
pub(crate) fn append_surface_events(transcript: &Mutex<Session>, events: &[MeterEvent]) {
    let uuid = next_uuid();
    let text = serde_json::to_string(events).unwrap_or_default();
    let _ = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .append_notice(&uuid, "surface_event", &text);
}

/// 纯落盘 [`SurfacePersistFn`] 工厂：会话装配接入策略账本事件持久化。
pub fn surface_persist_to_transcript(transcript: Arc<Mutex<Session>>) -> SurfacePersistFn {
    Arc::new(move |events: &[MeterEvent]| {
        append_surface_events(&transcript, events);
    })
}
