//! `runtime_context` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

use ava_providers::InputContentBlock;
use futures_util::future::BoxFuture;

use super::{cleared_body, SlotProjector, SlotSnapshotSource};
use crate::message::AgentMessage;
use crate::reminder::ReminderKind;

/// 固定内容源。
fn fixed_source(value: Option<&'static str>) -> SlotSnapshotSource {
    Arc::new(move || {
        Box::pin(async move { value.map(str::to_string) }) as BoxFuture<'static, Option<String>>
    })
}

/// 可变内容单元：测试中途换值模拟状态变化。
type Cell = Arc<Mutex<Option<String>>>;

fn cell(value: Option<&str>) -> Cell {
    Arc::new(Mutex::new(value.map(str::to_string)))
}

fn cell_source(c: Cell) -> SlotSnapshotSource {
    Arc::new(move || {
        let c = Arc::clone(&c);
        Box::pin(async move { c.lock().unwrap().clone() }) as BoxFuture<'static, Option<String>>
    })
}

/// 取 meta user 消息的文本与 meta 标记。
fn meta_text(message: &AgentMessage) -> (&str, bool) {
    match message {
        AgentMessage::User(u) => match u.content.first() {
            Some(InputContentBlock::Text { text }) => (text.as_str(), u.meta),
            _ => panic!("expected text user message"),
        },
        _ => panic!("expected user message"),
    }
}

#[tokio::test]
async fn first_snapshot_emits_then_dedupes() {
    let projector = SlotProjector::new(vec![(ReminderKind::Goal, fixed_source(Some("goal body")))]);
    let first = projector.drain(5).await;
    assert_eq!(first.len(), 1);
    let (text, meta) = meta_text(&first[0]);
    assert!(meta);
    assert_eq!(
        text,
        "<system-reminder slot=\"goal\">\ngoal body\n</system-reminder>"
    );
    // 内容不变：不产节点（digest 去重）。
    assert!(projector.drain(7).await.is_empty());
}

#[tokio::test]
async fn changed_content_emits_new_node() {
    let c = cell(Some("v1"));
    let projector = SlotProjector::new(vec![(ReminderKind::Todo, cell_source(c.clone()))]);
    assert_eq!(projector.drain(0).await.len(), 1);
    *c.lock().unwrap() = Some("v2".to_string());
    let out = projector.drain(1).await;
    assert_eq!(out.len(), 1);
    assert!(meta_text(&out[0]).0.contains("v2"));
}

#[tokio::test]
async fn never_and_empty_stay_silent() {
    let projector =
        SlotProjector::new(vec![(ReminderKind::Memory, fixed_source(None))]);
    assert!(projector.drain(0).await.is_empty());
    assert!(projector.drain(1).await.is_empty());
}

#[tokio::test]
async fn empty_after_live_emits_cleared_once_then_recovers() {
    let c = cell(Some("v1"));
    let projector = SlotProjector::new(vec![(ReminderKind::Goal, cell_source(c.clone()))]);
    assert_eq!(projector.drain(0).await.len(), 1);
    *c.lock().unwrap() = None;
    let out = projector.drain(1).await;
    assert_eq!(out.len(), 1);
    let (text, _) = meta_text(&out[0]);
    assert!(text.contains(&cleared_body("goal")));
    // CLEARED 稳态不再重发（Live{CLEARED} + 空 = 同文去重）。
    assert!(projector.drain(2).await.is_empty());
    // 内容恢复：重新产出快照。
    *c.lock().unwrap() = Some("v2".to_string());
    let out = projector.drain(3).await;
    assert_eq!(out.len(), 1);
    assert!(meta_text(&out[0]).0.contains("v2"));
}

#[tokio::test]
async fn note_folded_rebuilds_covered_slot_only() {
    let goal = cell(Some("goal v1"));
    let todo = cell(Some("todo v1"));
    let projector = SlotProjector::new(vec![
        (ReminderKind::Goal, cell_source(goal.clone())),
        (ReminderKind::Todo, cell_source(todo.clone())),
    ]);
    // 两条产出：goal seq=7、todo seq=8（产出序 = 注册序）。
    assert_eq!(projector.drain(7).await.len(), 2);
    // 折叠 [0, 7)：不覆盖任何节点 → 无重建。
    projector.note_folded(7);
    assert!(projector.drain(10).await.is_empty());
    // 折叠 [0, 8)：覆盖 goal（seq 7）、不覆盖 todo（seq 8）→ 仅 goal 重建。
    projector.note_folded(8);
    let out = projector.drain(20).await;
    assert_eq!(out.len(), 1);
    let (text, _) = meta_text(&out[0]);
    assert!(text.starts_with("<system-reminder slot=\"goal\">"));
    assert!(text.contains("goal v1"));
    // 折叠 [0, 21)：覆盖重建后的 goal（seq 20）与 todo（seq 8）→ 双双重建。
    projector.note_folded(21);
    assert_eq!(projector.drain(30).await.len(), 2);
}

#[tokio::test]
async fn folded_slot_with_empty_content_remarks_cleared() {
    let c = cell(Some("v1"));
    let projector = SlotProjector::new(vec![(ReminderKind::Goal, cell_source(c.clone()))]);
    assert_eq!(projector.drain(0).await.len(), 1);
    *c.lock().unwrap() = None;
    projector.note_folded(5);
    // Gone + 空 → CLEARED 重标记（对齐 dsh：折叠后旧快照不再适用须显式声明）。
    let out = projector.drain(5).await;
    assert_eq!(out.len(), 1);
    assert!(meta_text(&out[0]).0.contains(&cleared_body("goal")));
    // CLEARED 节点自身再被折叠且仍为空 → 再次重标记。
    projector.note_folded(6);
    let out = projector.drain(10).await;
    assert_eq!(out.len(), 1);
    assert!(meta_text(&out[0]).0.contains(&cleared_body("goal")));
}
