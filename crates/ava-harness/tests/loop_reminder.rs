//! ReminderBus 注入管线集成断言（mock LlmStream，全离线）：
//! 宿主将总线组合进 `prepare_step`（零 poll：内核不感知总线）、meta 消息
//! 轮首注入、框架文本完整、digest 去重与随行（None）重注入。

mod common;

use std::sync::{Arc, Mutex};

use ava_harness::{
    run_agent_loop, AgentContext, AgentMessage, LoopConfig, PrepareStep, Reminder, ReminderBus,
    ReminderKind, ReminderSource, DEFAULT_REMINDER_MAX_BYTES,
};
use ava_providers::InputContentBlock;
use common::{collector, pass_through, text_turn, MockStream, MODEL};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// 固定返回脚本化提醒的测试源。
fn static_source(reminders: Vec<Reminder>) -> ReminderSource {
    Arc::new(move || {
        let reminders = reminders.clone();
        Box::pin(async move { reminders }) as BoxFuture<'static, Vec<Reminder>>
    })
}

fn bus_with(reminders: Vec<Reminder>) -> Arc<ReminderBus> {
    Arc::new(ReminderBus::new(vec![static_source(reminders)], DEFAULT_REMINDER_MAX_BYTES))
}

/// 宿主侧组合范式：`prepare_step` 闭包捕获总线，每步 drain 产出注入消息
/// （内核不感知总线存在——零 poll 原则的宿主实现）。
fn bus_prepare_step(bus: Arc<ReminderBus>) -> PrepareStep {
    Arc::new(move |_ctx| {
        let bus = bus.clone();
        Box::pin(async move { bus.drain().await }) as BoxFuture<'static, Vec<AgentMessage>>
    })
}

fn wrapped(body: &str) -> String {
    format!("<system-reminder>\n{body}\n</system-reminder>")
}

/// 提取请求消息的首文本块（pass_through 下每条 user 消息一个）。
// 测试辅助函数（非 #[test] 体）不享受 unwrap 的 test 豁免，定向放行。
#[allow(clippy::unwrap_used)]
fn request_texts(stream: &MockStream) -> Vec<String> {
    stream
        .last_request()
        .unwrap()
        .messages
        .iter()
        .filter_map(|m| match m.content.first() {
            Some(InputContentBlock::Text { text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn reminder_bus_injects_meta_message_at_step_boundary() {
    let stream = MockStream::scripted(vec![text_turn("hello")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, pass_through());
    config.hooks.prepare_step =
        Some(bus_prepare_step(bus_with(vec![Reminder::state(
            ReminderKind::Goal,
            Some("g1".into()),
            "goal body",
        )])));
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 上下文：prompt → reminder（meta）→ assistant。
    let reminder_text = wrapped("goal body");
    assert_eq!(messages.len(), 3);
    match &messages[1] {
        AgentMessage::User(user) => {
            assert!(user.meta);
            match &user.content[0] {
                InputContentBlock::Text { text } => assert_eq!(text, &reminder_text),
                _ => panic!("reminder 消息应为纯文本"),
            }
        }
        _ => panic!("reminder 应注入为 user 消息"),
    }

    // LLM 请求携带包裹后的提醒（meta 消息对模型可见）。
    assert_eq!(
        request_texts(&stream),
        vec!["hi".to_string(), reminder_text]
    );
}

#[tokio::test]
async fn reminder_bus_dedupes_digest_and_reinjects_transient() {
    // step 注入源每次供给一条：s1 于 turn1 step1 注入，s2 于 turn2 step1
    // 注入（turn1 纯文本收口后由 prepare_turn 供新轮输入）。
    let steering = {
        let queue = Arc::new(Mutex::new(vec![
            AgentMessage::user_text("s1"),
            AgentMessage::user_text("s2"),
        ]));
        Arc::new(move |_ctx| {
            let queue = queue.clone();
            Box::pin(async move {
                let mut q = queue.lock().unwrap();
                if q.is_empty() {
                    Vec::new()
                } else {
                    vec![q.remove(0)]
                }
            }) as BoxFuture<'static, Vec<AgentMessage>>
        }) as PrepareStep
    };
    let stream = MockStream::scripted(vec![text_turn("one"), text_turn("two")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, pass_through());
    config.hooks.prepare_step = {
        let steering = steering.clone();
        let bus = bus_with(vec![
            Reminder::state(ReminderKind::Goal, Some("g1".into()), "goal body"),
            Reminder::state(ReminderKind::Todo, /*digest*/ None, "todo body"),
        ]);
        Some(Arc::new(move |ctx| {
            let steering = steering.clone();
            let bus = bus.clone();
            Box::pin(async move {
                let mut messages = steering(ctx).await;
                messages.extend(bus.drain().await);
                messages
            }) as BoxFuture<'static, Vec<AgentMessage>>
        }) as PrepareStep)
    };
    config.hooks.prepare_turn = {
        let queue = Arc::new(Mutex::new(vec![AgentMessage::user_text("next")]));
        Some(Arc::new(move || {
            let queue = queue.clone();
            Box::pin(async move {
                let mut q = queue.lock().unwrap();
                if q.is_empty() {
                    Vec::new()
                } else {
                    vec![q.remove(0)]
                }
            }) as BoxFuture<'static, Vec<AgentMessage>>
        }) as ava_harness::PrepareTurn)
    };
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 两次请求的消息序列（pass_through 仅映射 user 消息）：
    // turn1 注入 hi + s1 + goal + todo；turn2 轮输入公告 next（prepare_turn
    // 供给先于一切 step 注入）+ s2 + todo（goal 命中 digest 去重）。
    assert_eq!(
        request_texts(&stream),
        vec![
            "hi".to_string(),
            "s1".to_string(),
            wrapped("goal body"),
            wrapped("todo body"),
            "next".to_string(),
            "s2".to_string(),
            wrapped("todo body"),
        ]
    );
}
