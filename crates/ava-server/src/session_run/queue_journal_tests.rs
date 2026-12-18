//! `queue_journal` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::sync::{Arc, Mutex};

use ava_harness::transcript::{
    Session, TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole,
};
use ava_providers::InputContentBlock;

use super::{
    rebuild_queue, record_cancelled, record_promoted, record_queued, record_updated, QueueChannel,
    CANCELLED_KIND, INJECTED_KIND, PROMOTED_KIND, QUEUED_KIND, UPDATED_KIND,
};
use crate::bridges::transcript::TranscriptBridge;
use crate::steering::PendingMessage;

/// 构造 notice transcript item（形态与 `Session::append_notice` 落盘一致）。
fn notice_item(subtype: &str, text: &str) -> TranscriptItem {
    TranscriptItem {
        item_type: "notice".to_string(),
        uuid: Some("u1".to_string()),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::Notice,
            content: vec![TranscriptBlock::Text {
                text: text.to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: Some(subtype.to_string()),
        is_meta: Some(true),
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

fn queued_json(id: &str, channel: &str, text: &str) -> String {
    format!(
        r#"{{"id":"{id}","channel":"{channel}","content":[{{"type":"text","text":"{text}"}}]}}"#
    )
}

/// 重放后按序取两条通道的文本（消费即出队）。
fn drain_texts(queue: &crate::steering::SteeringQueue) -> (Vec<String>, Vec<String>) {
    let texts = |messages: Vec<ava_harness::message::AgentMessage>| {
        messages
            .into_iter()
            .map(|m| match m {
                ava_harness::message::AgentMessage::User(u) => match &u.content[0] {
                    InputContentBlock::Text { text } => text.clone(),
                    _ => String::new(),
                },
                _ => String::new(),
            })
            .collect::<Vec<_>>()
    };
    let steering = texts(queue.take_steering());
    let follow_up = texts(queue.take_follow_up());
    (steering, follow_up)
}

#[test]
#[serial]
fn unpaired_queued_rebuilds_into_channel_queues() {
    // 重启恢复核心场景：queued 无配对 injected/cancelled → 重建。
    let items = vec![
        notice_item(QUEUED_KIND, &queued_json("s1", "steering", "插话一")),
        notice_item(QUEUED_KIND, &queued_json("f1", "follow_up", "排队一")),
        notice_item(QUEUED_KIND, &queued_json("f2", "follow_up", "排队二")),
    ];
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    assert_eq!(steering, vec!["插话一"]);
    assert_eq!(follow_up, vec!["排队一", "排队二"]);
}

#[test]
#[serial]
fn paired_injected_and_cancelled_are_removed() {
    let items = vec![
        notice_item(QUEUED_KIND, &queued_json("s1", "steering", "已注入")),
        notice_item(INJECTED_KIND, r#"{"id":"s1"}"#),
        notice_item(QUEUED_KIND, &queued_json("s2", "steering", "已撤回")),
        notice_item(CANCELLED_KIND, r#"{"id":"s2"}"#),
        notice_item(QUEUED_KIND, &queued_json("s3", "steering", "存活")),
    ];
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    assert_eq!(steering, vec!["存活"]);
    assert!(follow_up.is_empty());
}

#[test]
#[serial]
fn updated_rewrites_content_keeping_order() {
    let items = vec![
        notice_item(QUEUED_KIND, &queued_json("s1", "steering", "原文")),
        notice_item(QUEUED_KIND, &queued_json("s2", "steering", "第二条")),
        notice_item(
            UPDATED_KIND,
            r#"{"id":"s1","content":[{"type":"text","text":"编辑后"}]}"#,
        ),
    ];
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    // 编辑保持队列顺序。
    assert_eq!(steering, vec!["编辑后", "第二条"]);
    assert!(follow_up.is_empty());
}

#[test]
#[serial]
fn corrupt_payloads_are_skipped_without_blocking_rest() {
    let items = vec![
        notice_item(QUEUED_KIND, "not json"),
        notice_item(
            QUEUED_KIND,
            r#"{"id":"x","channel":"unknown","content":[]}"#,
        ),
        notice_item("other_kind", r#"{"id":"y"}"#),
        notice_item(QUEUED_KIND, &queued_json("s1", "steering", "有效")),
    ];
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    assert_eq!(steering, vec!["有效"]);
    assert!(follow_up.is_empty());
}

#[test]
#[serial]
fn attachment_blocks_survive_journal_roundtrip() {
    let items = vec![notice_item(
        QUEUED_KIND,
        r#"{"id":"s1","channel":"steering","content":[{"type":"text","text":"看图"},{"type":"image","image_url":"data:image/png;base64,abc"}]}"#,
    )];
    let queue = rebuild_queue(&items);
    let taken = queue.take_steering();
    match &taken[0] {
        ava_harness::message::AgentMessage::User(u) => {
            // D4：附件块保真，注入时以完整消息进上下文。
            assert_eq!(u.content.len(), 2);
            assert_eq!(u.queue_id.as_deref(), Some("s1"));
        }
        _ => panic!("expected user message"),
    }
}

#[test]
#[serial]
fn record_and_rebuild_roundtrip_via_transcript_bridge() {
    let dir = std::env::temp_dir().join(format!("ava_queue_journal_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let session = Session::start(&dir, std::path::Path::new(".")).expect("session start");
    let transcript = Arc::new(Mutex::new(session));
    let bridge = TranscriptBridge::shared(Arc::clone(&transcript), None);
    record_queued(
        &bridge,
        "s1",
        QueueChannel::Steering,
        &PendingMessage::text("插话"),
    );
    record_queued(
        &bridge,
        "f1",
        QueueChannel::FollowUp,
        &PendingMessage::text("排队"),
    );
    record_updated(&bridge, "f1", &PendingMessage::text("排队改"));
    record_promoted(&bridge, "f1");
    record_cancelled(&bridge, "s1");
    let items = transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .items
        .clone();
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    // s1 被 cancelled 移除；f1 经 updated + promoted 落 steering 通道。
    assert_eq!(steering, vec!["排队改"], "promoted 条目落 steering 通道");
    assert!(follow_up.is_empty(), "promoted 条目迁出 follow_up");
    drop(bridge);
    drop(transcript);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn promoted_moves_entry_to_steering_channel() {
    // 提升重放：follow_up 排队条目经 promoted 事件后落 steering 通道（id 不变）。
    let items = vec![
        notice_item(QUEUED_KIND, &queued_json("f1", "follow_up", "排队一")),
        notice_item(QUEUED_KIND, &queued_json("f2", "follow_up", "排队二")),
        notice_item(PROMOTED_KIND, r#"{"id":"f1"}"#),
    ];
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    assert_eq!(steering, vec!["排队一"]);
    assert_eq!(follow_up, vec!["排队二"]);
    // 注入的排队条目提升后未命中 → 不重建。
    let items = vec![
        notice_item(QUEUED_KIND, &queued_json("f1", "follow_up", "排队")),
        notice_item(INJECTED_KIND, r#"{"id":"f1"}"#),
        notice_item(PROMOTED_KIND, r#"{"id":"f1"}"#),
    ];
    let queue = rebuild_queue(&items);
    let (steering, follow_up) = drain_texts(&queue);
    assert!(steering.is_empty());
    assert!(follow_up.is_empty());
}

#[test]
#[serial]
fn empty_items_produce_empty_queue() {
    let queue = rebuild_queue(&[]);
    assert!(queue.take_steering().is_empty());
    assert!(queue.take_follow_up().is_empty());
}
