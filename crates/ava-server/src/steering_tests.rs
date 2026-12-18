//! `steering` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use super::*;

fn user_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::User(u) => match &u.content[0] {
            ava_providers::InputContentBlock::Text { text } => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn queue_id_of(message: &AgentMessage) -> Option<String> {
    match message {
        AgentMessage::User(u) => u.queue_id.clone(),
        _ => None,
    }
}

#[test]
fn push_then_take_drains_and_returns_user_messages() {
    let queue = SteeringQueue::new();
    queue.push_steering(PendingMessage::text("先看 A 文件"));
    queue.push_steering(PendingMessage::text("再看 B 文件"));
    let taken = queue.take_steering();
    assert_eq!(taken.len(), 2);
    assert!(matches!(&taken[0], AgentMessage::User(_)));
    assert_eq!(user_text(&taken[0]), "先看 A 文件");
    // 返回即出队：二次 poll 为空。
    assert!(queue.take_steering().is_empty());
    queue.push_follow_up(PendingMessage::text("补充一句"));
    assert_eq!(queue.take_follow_up().len(), 1);
    assert!(queue.take_follow_up().is_empty());
    // 双通道隔离：steering 取空不影响 follow-up（互不串道）。
    queue.push_steering(PendingMessage::text("s"));
    assert!(queue.take_follow_up().is_empty());
}

#[test]
fn entries_carry_ids_matching_push_return() {
    let queue = SteeringQueue::new();
    let steer_id = queue.push_steering(PendingMessage::text("插话"));
    let follow_id = queue.push_follow_up(PendingMessage::text("追加"));
    assert_ne!(steer_id, follow_id);
    let steer = queue.take_steering();
    let follow = queue.take_follow_up();
    assert_eq!(queue_id_of(&steer[0]), Some(steer_id));
    assert_eq!(queue_id_of(&follow[0]), Some(follow_id));
}

/// peek_follow_up 预览不消费（turn 边界覆盖槽刷新的时序前提）：先于内核
/// `claim_next_turn` 预读条目 id 查投递侧表，随后内核 pop 消费同一条目。
#[test]
fn peek_follow_up_previews_without_consuming() {
    let queue = SteeringQueue::new();
    assert!(queue.peek_follow_up().is_none());
    let id = queue.push_follow_up(PendingMessage::text("排队消息"));
    let peeked = queue.peek_follow_up().expect("peek 应见队首条目");
    assert_eq!(peeked.id, id);
    // 预览不消费：pop 取走 peek 过的同一条目。
    let popped = queue
        .pop_follow_up_entry()
        .expect("pop 应取走 peek 过的条目");
    assert_eq!(popped.id, id);
    assert!(queue.peek_follow_up().is_none());
}

#[test]
fn pending_message_keeps_attachment_blocks_for_full_injection() {
    // D4：条目携带完整内容块（文本 + 附件），注入时以完整消息进上下文。
    let message = PendingMessage {
        content: vec![
            ava_providers::InputContentBlock::Text {
                text: "看这张图".into(),
            },
            ava_providers::InputContentBlock::Image {
                image_url: "data:image/png;base64,abc".into(),
            },
        ],
        meta: false,
    };
    let queue = SteeringQueue::new();
    let id = queue.push_steering(message.clone());
    let taken = queue.take_steering();
    match &taken[0] {
        AgentMessage::User(u) => {
            assert_eq!(u.content.len(), 2);
            assert_eq!(u.queue_id.as_deref(), Some(id.as_str()));
        }
        _ => panic!("expected user message"),
    }
    assert_eq!(message.text_of(), "看这张图");
}

#[test]
fn cancel_and_edit_target_queued_items_across_both_channels() {
    let queue = SteeringQueue::new();
    let id1 = queue.push_steering(PendingMessage::text("原始文案"));
    let id2 = queue.push_steering(PendingMessage::text("第二条"));
    let id3 = queue.push_follow_up(PendingMessage::text("排队消息"));
    assert_ne!(id1, id2);
    // 编辑：改内容不改顺序（steering 通道）。
    assert!(queue.edit(&id1, PendingMessage::text("编辑后文案")));
    // 撤回：命中移除，未命中返回 false。
    assert!(queue.cancel(&id2));
    assert!(!queue.cancel(&id2));
    // follow-up 通道同样可撤回/编辑（queue 模式删除/编辑操作）。
    assert!(queue.edit(&id3, PendingMessage::text("排队改文案")));
    assert!(queue.cancel(&id3));
    assert!(!queue.cancel(&id3));
    let taken = queue.take_steering();
    assert_eq!(taken.len(), 1);
    assert_eq!(user_text(&taken[0]), "编辑后文案");
    // 返回即出队：撤回/编辑不再命中。
    assert!(!queue.edit(&id1, PendingMessage::text("x")));
    assert!(queue.take_follow_up().is_empty());
}

#[test]
fn promote_moves_entry_from_follow_up_to_steering_keeping_id_and_content() {
    let queue = SteeringQueue::new();
    let id = queue.push_follow_up(PendingMessage::text("排队消息"));
    // 提升：follow_up → steering，id 与内容保持。
    let message = queue.promote(&id).expect("排队条目应可提升");
    assert_eq!(message.text_of(), "排队消息");
    let steering = queue.take_steering();
    assert_eq!(steering.len(), 1);
    assert_eq!(user_text(&steering[0]), "排队消息");
    assert_eq!(queue_id_of(&steering[0]), Some(id.clone()));
    assert!(queue.take_follow_up().is_empty());
    // 未命中（已消费 / 不存在）→ None，且不产生副作用。
    assert!(queue.promote(&id).is_none());
    assert!(queue.promote("missing").is_none());
    assert!(queue.take_steering().is_empty());
    // steering 通道条目不可提升（仅 follow_up → steering 单向）。
    let steer_id = queue.push_steering(PendingMessage::text("插话"));
    assert!(queue.promote(&steer_id).is_none());
    assert_eq!(queue.take_steering().len(), 1);
}

#[test]
fn background_exit_notification_wraps_task_notification_tag() {
    let queue = SteeringQueue::new();
    queue.notify_background_exit("bg-1", "cargo build", Some(0));
    queue.notify_background_exit("bg-2", "cargo test", None);
    // 通知走插话通道（轮内提醒，不开启新轮）。
    let messages = queue.take_steering();
    assert_eq!(messages.len(), 2);
    let texts: Vec<String> = messages.iter().map(user_text).collect();
    // 首行防误解 banner，随后 task-notification 标签包裹。
    assert!(texts[0].starts_with(NOTICE_BANNER), "text: {}", texts[0]);
    assert!(
        texts[0].contains("<task-notification>"),
        "text: {}",
        texts[0]
    );
    assert!(
        texts[0].ends_with("</task-notification>"),
        "text: {}",
        texts[0]
    );
    // 状态词与结果一致：退出码 0 → 成功完成（非「已完成（退出码 0）」）。
    assert!(
        texts[0].contains("#bg-1") && texts[0].contains("成功完成"),
        "text: {}",
        texts[0]
    );
    assert!(texts[1].contains("被终止"), "text: {}", texts[1]);
}

#[test]
fn background_exit_notice_text_carries_status_words_and_tail_preview() {
    // 成功 + 预览：状态词 + 预览段内嵌。
    let ok = background_exit_notice_text("7", "ps", Some(0), Some("tail-out"));
    assert!(ok.starts_with(NOTICE_BANNER), "text: {ok}");
    assert!(ok.contains("成功完成"), "text: {ok}");
    assert!(ok.contains("输出预览（尾部）：\ntail-out\n"), "text: {ok}");
    // 失败：退出码如实表述，无预览段。
    let failed = background_exit_notice_text("7", "ps", Some(1), None);
    assert!(failed.contains("失败（退出码 1）"), "text: {failed}");
    assert!(!failed.contains("输出预览"), "text: {failed}");
    // 被终止。
    let killed = background_exit_notice_text("7", "ps", None, None);
    assert!(killed.contains("被终止"), "text: {killed}");
}

#[test]
fn worker_completion_notification_carries_agent_id() {
    let queue = SteeringQueue::new();
    queue.notify_worker_completion("w1", Some("side-7"), "completed", "报告");
    queue.notify_worker_completion("w2", None, "failed", "boom");
    let messages = queue.take_steering();
    let first = user_text(&messages[0]);
    assert!(
        first.starts_with(NOTICE_BANNER)
            && first.contains("#w1")
            && first.contains("side-7")
            && first.contains("completed"),
        "text: {first}"
    );
    let second = user_text(&messages[1]);
    assert!(
        !second.contains("agent_id"),
        "无 agent_id 时不带反查键行: {second}"
    );
    assert!(second.contains("failed"), "text: {second}");
}

#[tokio::test]
async fn inbox_bridge_claims_partitions() {
    // D-021 桥接：Inbox 端口 claim = steering 分区整批，claim_next_turn =
    // follow-up 分区一条（D-019）；返回即出队，has_pending 覆盖双分区。
    let queue = Arc::new(SteeringQueue::new());
    queue.push_steering(PendingMessage::text("插话"));
    queue.push_follow_up(PendingMessage::text("追加"));
    let inbox: Arc<dyn ava_harness::Inbox> = Arc::clone(&queue) as _;
    assert!(inbox.has_pending());
    let got_steer = inbox.claim().await;
    assert_eq!(got_steer.len(), 1);
    assert_eq!(user_text(&got_steer[0]), "插话");
    assert!(inbox.has_pending(), "follow-up 仍有待消费条目");
    let got_follow = inbox.claim_next_turn().await;
    assert_eq!(got_follow.len(), 1);
    assert_eq!(user_text(&got_follow[0]), "追加");
    // 返回即出队。
    assert!(inbox.claim().await.is_empty());
    assert!(inbox.claim_next_turn().await.is_empty());
    assert!(!inbox.has_pending());
}

#[test]
fn notification_entries_carry_meta_flag_through_injection() {
    // §4.6 渲染语义：通知类条目以 meta user 消息注入（前端不渲染为用户气泡）。
    let queue = SteeringQueue::new();
    queue.notify_background_exit("bg-1", "cargo build", Some(0));
    queue.push_steering(PendingMessage::text("用户插话"));
    let taken = queue.take_steering();
    assert!(
        matches!(&taken[0], AgentMessage::User(u) if u.meta),
        "通知条目为 meta"
    );
    assert!(
        matches!(&taken[1], AgentMessage::User(u) if !u.meta),
        "用户条目非 meta"
    );
}

#[test]
fn snapshot_lists_user_entries_in_consume_order_and_skips_meta() {
    // B-3 队列恢复：快照只读不消费，meta 通知类条目（非用户可见）不返回，
    // 顺序 = 消费顺序（steering 在前，follow_up 在后）。
    let queue = SteeringQueue::new();
    let steer_id = queue.push_steering(PendingMessage::text("插话内容"));
    queue.push_steering(PendingMessage::meta_text("系统通知"));
    let follow_id = queue.push_follow_up(PendingMessage::text("排队内容"));

    let snapshot = queue.snapshot();
    assert_eq!(
        snapshot,
        vec![
            QueueSnapshotEntry {
                id: steer_id,
                channel: "steering",
                text: "插话内容".to_string(),
            },
            QueueSnapshotEntry {
                id: follow_id,
                channel: "follow_up",
                text: "排队内容".to_string(),
            },
        ]
    );
    // 只读：快照后条目仍在队列中等待消费。
    assert_eq!(queue.queue_depth(), 3);
}

#[test]
fn push_steering_journaled_flags_entry_for_restart_rebuild() {
    // §7 journal 语义：worker 结论 busy 排队走 journaled 条目（重启随 queued
    // journal 重建恢复）；shell 退出等通知走 volatile（无排队溯源）。
    let queue = SteeringQueue::new();
    queue.push_steering_journaled(PendingMessage::meta_text("worker 结论"));
    let entries = queue.take_steering_entries();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].journaled);
    assert!(queue.is_empty());

    queue.push_steering(PendingMessage::meta_text("shell 通知"));
    let entries = queue.take_steering_entries();
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].journaled);
    assert!(queue.is_empty());
}
