//! `session_run::compaction` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 锚定失败/中止终态的**可见 notice 落盘**：live 由 `compaction_end` 就地转
//! 终态，reload 靠落盘 notice 重建同一分隔线——两侧同 id 收敛。

use serial_test::serial;
use std::sync::{Arc, Mutex};

use ava_harness::compaction::{CompactionEvent, CompactionOutcome};

use super::*;

/// 临时会话 + 事件收集器（transcript 落盘与事件流同源构造）。
type RigParts = (
    Arc<Mutex<Session>>,
    Arc<Mutex<Vec<SessionEvent>>>,
    CompactionEmitter,
);

fn rig() -> RigParts {
    let dir = std::env::temp_dir().join(format!(
        "ava_session_run_compaction_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));
    let transcript = Arc::new(Mutex::new(
        Session::start(&dir, &dir).unwrap_or_else(|e| panic!("启动临时 transcript 失败: {e}")),
    ));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let emit: SessionEventEmitter = Arc::new(move |event: &SessionEvent| {
        sink.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
    });
    let emitter = compaction_emitter(Arc::clone(&transcript), &emit);
    (transcript, events, emitter)
}

fn end(outcome: CompactionOutcome) -> CompactionEvent {
    CompactionEvent::End {
        outcome,
        reason: Some(Arc::from("summary unavailable")),
        pre_compact_tokens: 0,
        post_compact_tokens: 0,
        messages_summarized: 0,
        context: None,
    }
}

/// 落盘 notice 的 (uuid, subtype) 列表。
fn persisted_notices(transcript: &Arc<Mutex<Session>>) -> Vec<(String, String)> {
    let session = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    session
        .items
        .iter()
        .filter(|item| item.item_type == "notice")
        .map(|item| {
            (
                item.uuid.clone().unwrap_or_default(),
                item.subtype.clone().unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
#[serial]
fn failed_end_persists_visible_notice_with_event_uuid() {
    let (transcript, events, emitter) = rig();
    (emitter)(&end(CompactionOutcome::Failed));

    let uuid = {
        let events = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match events.first().expect("应有 compaction_end 事件") {
            SessionEvent::CompactionEnd { outcome, uuid, .. } => {
                assert_eq!(outcome, "failed");
                assert!(!uuid.is_empty(), "失败终态必须携带落盘 notice uuid");
                uuid.clone()
            }
            other => panic!("期望 CompactionEnd: {other:?}"),
        }
    };
    let notices = persisted_notices(&transcript);
    assert!(
        notices
            .iter()
            .any(|(u, kind)| kind == "compact_failed" && *u == uuid),
        "失败终态 notice 未落盘或 uuid 不同源: {notices:?}"
    );
    // 隐藏审计 bracket 仍成对落盘（fork/seed 切分锚点）。
    assert!(notices.iter().any(|(_, kind)| kind == "compaction_end"));
}

#[test]
#[serial]
fn cancelled_end_persists_visible_notice() {
    let (transcript, _events, emitter) = rig();
    (emitter)(&end(CompactionOutcome::Cancelled));
    let notices = persisted_notices(&transcript);
    assert!(
        notices
            .iter()
            .any(|(_, kind)| kind == "compaction_cancelled"),
        "中止终态 notice 未落盘: {notices:?}"
    );
}

#[test]
#[serial]
fn completed_end_persists_no_visible_notice() {
    let (transcript, events, emitter) = rig();
    (emitter)(&end(CompactionOutcome::Completed));
    let notices = persisted_notices(&transcript);
    assert!(
        !notices
            .iter()
            .any(|(_, kind)| kind == "compact_failed" || kind == "compaction_cancelled"),
        "成功终态不应落盘失败/中止 notice: {notices:?}"
    );
    let events = events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match events.first().expect("应有 compaction_end 事件") {
        SessionEvent::CompactionEnd { uuid, .. } => assert!(uuid.is_empty()),
        other => panic!("期望 CompactionEnd: {other:?}"),
    }
}
