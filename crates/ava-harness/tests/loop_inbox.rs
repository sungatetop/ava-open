//! Inbox 端口集成测试：step 前 claim 注入、轮尾 drain 续命（turn-end
//! extension）、turn 边界 claim_next_turn 开新轮、terminate/取消不消费、
//! inbox 对 prepare_turn 的优先级。

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ava_harness::{run_agent_loop, AgentContext, AgentMessage, Inbox, LoopConfig};
use common::{collector, full_convert, label, text_turn, tool_turn, MockStream, TestTool, MODEL};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// 脚本化 Inbox：claim/drain/claim_next_turn 依次弹出预定批次（耗尽返回空），
/// 记录调用次数供断言。
struct MockInbox {
    claims: Mutex<VecDeque<Vec<AgentMessage>>>,
    drains: Mutex<VecDeque<Vec<AgentMessage>>>,
    next_turns: Mutex<VecDeque<Vec<AgentMessage>>>,
    claim_calls: AtomicUsize,
    drain_calls: AtomicUsize,
}

impl MockInbox {
    fn new(claims: Vec<Vec<AgentMessage>>, drains: Vec<Vec<AgentMessage>>, next_turns: Vec<Vec<AgentMessage>>) -> Self {
        Self {
            claims: Mutex::new(VecDeque::from(claims)),
            drains: Mutex::new(VecDeque::from(drains)),
            next_turns: Mutex::new(VecDeque::from(next_turns)),
            claim_calls: AtomicUsize::new(0),
            drain_calls: AtomicUsize::new(0),
        }
    }
}

impl Inbox for MockInbox {
    fn claim(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        self.claim_calls.fetch_add(1, Ordering::SeqCst);
        let next = self.claims.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { next })
    }

    fn drain(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        self.drain_calls.fetch_add(1, Ordering::SeqCst);
        let next = self.drains.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { next })
    }

    fn claim_next_turn(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        let next = self.next_turns.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { next })
    }

    fn has_pending(&self) -> bool {
        false
    }
}

fn user_msg(text: &str) -> AgentMessage {
    AgentMessage::user_text(text)
}

#[tokio::test]
async fn drain_extends_turn_on_natural_stop() {
    // 首步自然收口候选：drain 非空 → steer 注入并延续同 turn 第二步；
    // 第二步收口 drain 空 → 真收口。
    let inbox = Arc::new(MockInbox::new(vec![], vec![vec![user_msg("steer")], vec![]], vec![vec![]]));
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.inbox = Some(inbox.clone());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![user_msg("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 两次请求同一 turn（turn_start/turn_end 各一次）；steer 在首轮回复落定
    // 后由 drain 注入（[hi, assistant a, steer]），随第二次请求进入模型
    // （turn-end extension 生效，消息不跨轮）。
    assert_eq!(stream.request_count(), 2);
    let request = stream.last_request().unwrap();
    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[2], ava_providers::InputMessage::user_text("steer"));
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_start").count(), 1);
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_end").count(), 1);
    assert_eq!(labels.iter().filter(|l| l.as_str() == "message_end:user").count(), 2);
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
    assert_eq!(inbox.drain_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn claim_next_turn_opens_new_turn_one_message_per_turn() {
    // drain 空 + next-turn 非空 → turn 边界取一条开新轮（D-019）；消费完收口。
    let inbox = Arc::new(MockInbox::new(
        vec![],
        vec![],
        vec![vec![user_msg("queued-1")], vec![user_msg("queued-2")], vec![]],
    ));
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b"), text_turn("c")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.inbox = Some(inbox.clone());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![user_msg("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 三个 turn：初始输入 + 两条排队消息各一轮。
    assert_eq!(stream.request_count(), 3);
    assert_eq!(
        stream.last_request().unwrap().messages.last().unwrap(),
        &ava_providers::InputMessage::user_text("queued-2")
    );
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_start").count(), 3);
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
}

#[tokio::test]
async fn claim_batch_injects_before_request() {
    // step 前 claim 整批注入（插话 + 通知同批），全部进入本次请求。
    let inbox = Arc::new(MockInbox::new(
        vec![vec![user_msg("s1"), user_msg("s2")]],
        vec![],
        vec![vec![]],
    ));
    let stream = MockStream::scripted(vec![text_turn("a")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.inbox = Some(inbox);
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![user_msg("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    assert_eq!(stream.request_count(), 1);
    let request = stream.last_request().unwrap();
    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[1], ava_providers::InputMessage::user_text("s1"));
    assert_eq!(request.messages[2], ava_providers::InputMessage::user_text("s2"));
}

#[tokio::test]
async fn batch_terminate_does_not_extend_turn() {
    // 整批 terminate 为显式终局：不 drain（显式短路），run 立即收口。
    let inbox = Arc::new(MockInbox::new(vec![], vec![vec![user_msg("late")]], vec![vec![]]));
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![tool_turn(vec![("c1", "stopper", serde_json::json!({}))])]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("stopper", executed).with_terminate(true)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.inbox = Some(inbox.clone());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![user_msg("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 单请求收口，drain 未被调用（terminate 短路在续命采样之前）。
    assert_eq!(stream.request_count(), 1);
    assert_eq!(inbox.drain_calls.load(Ordering::SeqCst), 0);
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_end").count(), 1);
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
}

#[tokio::test]
async fn cancel_keeps_inbox_entries() {
    // 请求前取消：claim/drain 均不执行，消息保留宿主队列（keepInbox 语义）。
    let inbox = Arc::new(MockInbox::new(
        vec![vec![user_msg("pending")]],
        vec![vec![user_msg("late")]],
        vec![vec![user_msg("queued")]],
    ));
    let stream = MockStream::scripted(vec![text_turn("a")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.inbox = Some(inbox.clone());
    let cancel = CancellationToken::new();
    cancel.cancel();

    run_agent_loop(
        vec![user_msg("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    assert_eq!(stream.request_count(), 0);
    assert_eq!(inbox.claim_calls.load(Ordering::SeqCst), 0);
    assert_eq!(inbox.drain_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn claim_next_turn_preferred_over_prepare_turn() {
    // inbox next-turn 优先；分区空时才回退 prepare_turn 钩子。
    let inbox = Arc::new(MockInbox::new(vec![], vec![], vec![vec![user_msg("from-inbox")], vec![]]));
    let hook_calls = Arc::new(AtomicUsize::new(0));
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b"), text_turn("c")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.inbox = Some(inbox);
    let hook_counter = hook_calls.clone();
    config.hooks.prepare_turn = Some(Arc::new(move || {
        // 仅首次供给 from-hook，其后返回空（避免无限续跑）。
        let n = hook_counter.fetch_add(1, Ordering::SeqCst);
        let out = if n == 0 { vec![user_msg("from-hook")] } else { Vec::new() };
        Box::pin(async move { out }) as BoxFuture<'static, Vec<AgentMessage>>
    }));
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![user_msg("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // turn 2 输入来自 inbox；turn 3 inbox 耗尽 → 回退 prepare_turn（首调）；
    // turn 3 收口后 hook 再调返回空 → run 收口。
    assert_eq!(stream.request_count(), 3);
    let last_request = stream.last_request().unwrap();
    assert_eq!(
        last_request.messages.last().unwrap(),
        &ava_providers::InputMessage::user_text("from-hook")
    );
    assert_eq!(hook_calls.load(Ordering::SeqCst), 2);
}
