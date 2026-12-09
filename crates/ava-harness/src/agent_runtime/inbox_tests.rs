//! `inbox` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

use crate::message::AgentMessage;

fn msg(text: &str) -> AgentMessage {
    AgentMessage::user_text(text)
}

#[test]
fn partitions_and_wakeup_flags() {
    let inbox = StatefulInbox::new();
    // followup → next-turn + 唤醒
    inbox.followup(msg("a")).unwrap();
    assert!(inbox.has_next_turn());
    assert!(!inbox.has_next_step());
    assert!(inbox.take_wakeup());
    assert!(!inbox.take_wakeup()); // 取走即清除

    // steer → next-step + 唤醒
    inbox.steer(msg("b")).unwrap();
    assert!(inbox.has_next_step());
    assert!(inbox.take_wakeup());

    // inject → next-step 不唤醒
    inbox.inject(msg("c")).unwrap();
    assert!(inbox.has_next_step());
    assert!(!inbox.take_wakeup()); // inject 不置唤醒
}

#[test]
fn claim_removes_and_has_pending() {
    let inbox = StatefulInbox::new();
    assert!(!inbox.has_pending());
    inbox.followup(msg("a")).unwrap();
    inbox.steer(msg("b")).unwrap();
    assert!(inbox.has_pending());

    // claim_open 取 next-turn 队首一条
    let opened = inbox.claim_open().unwrap();
    assert_eq!(opened, msg("a"));
    assert!(!inbox.has_next_turn());

    // drain_next_step 整批取走
    let drained = inbox.drain_next_step();
    assert_eq!(drained, vec![msg("b")]);
    assert!(!inbox.has_pending());
}

#[test]
fn capacity_backpressure() {
    let inbox = StatefulInbox::new();
    for i in 0..INBOX_CAPACITY {
        inbox.followup(msg(&format!("m{i}"))).unwrap();
    }
    let err = inbox.followup(msg("overflow")).unwrap_err();
    assert!(matches!(err, InboxError::Full("next-turn", n) if n == INBOX_CAPACITY));
}

#[tokio::test]
async fn notified_wakes_on_push() {
    let inbox = StatefulInbox::new();
    let handle = inbox.clone();
    let waiter = tokio::spawn(async move {
        handle.notified().await;
        handle.has_pending()
    });
    // 确保 waiter 已挂起后再投递。
    tokio::task::yield_now().await;
    inbox.steer(msg("wake")).unwrap();
    assert!(waiter.await.unwrap());
}

#[tokio::test]
async fn inbox_trait_consumption() {
    use crate::inbox::Inbox as _;
    let inbox = StatefulInbox::new();
    inbox.steer(msg("s1")).unwrap();
    inbox.followup(msg("t1")).unwrap();

    // next-turn 优先：claim_next_turn 取队首
    let next_turn = inbox.claim_next_turn().await;
    assert_eq!(next_turn, vec![msg("t1")]);

    // claim = drain next-step 整批
    let claimed = inbox.claim().await;
    assert_eq!(claimed, vec![msg("s1")]);
    assert!(!inbox.has_pending());
}
