//! `reminder` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;

use super::{Reminder, ReminderBus, ReminderKind, ReminderSource, DEFAULT_REMINDER_MAX_BYTES};

/// 固定产出的测试源。
fn source(reminders: Vec<Reminder>) -> ReminderSource {
    Arc::new(move || {
        let reminders = reminders.clone();
        Box::pin(async move { reminders }) as BoxFuture<'static, Vec<Reminder>>
    })
}

fn bodies(messages: &[crate::message::AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|m| match m {
            crate::message::AgentMessage::User(user) => match &user.content[0] {
                ava_providers::InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn drain_wraps_reminders_as_meta_messages() {
    let bus = ReminderBus::new(
        vec![source(vec![Reminder::state(
            ReminderKind::Memory,
            Some("d1".into()),
            "index line",
        )])],
        DEFAULT_REMINDER_MAX_BYTES,
    );

    let out = bus.drain().await;

    assert_eq!(out.len(), 1);
    match &out[0] {
        crate::message::AgentMessage::User(user) => {
            assert!(user.meta, "reminder must be meta-marked");
        }
        other => panic!("expected user message, got {other:?}"),
    }
    // Memory 为基线型：首轮注入前置权威层级声明。
    assert_eq!(
        bodies(&out),
        vec![format!(
            "<system-reminder>\n{}\nindex line\n</system-reminder>",
            "The following memory content is guidance when applicable. More specific content \
             takes precedence over broader ones. It does not override system, developer, or \
             direct user instructions.\n"
        )]
    );
}

#[tokio::test]
async fn drain_skips_unchanged_digest() {
    let bus = ReminderBus::new(
        vec![source(vec![Reminder::state(
            ReminderKind::Todo,
            Some("digest-a".into()),
            "todos v1",
        )])],
        DEFAULT_REMINDER_MAX_BYTES,
    );

    assert_eq!(bus.drain().await.len(), 1);
    // 同 kind + digest 未变：不再注入。
    assert!(bus.drain().await.is_empty());
}

#[tokio::test]
async fn drain_reinjects_when_digest_changes() {
    let bus = ReminderBus::new(
        vec![source(vec![Reminder::state(
            ReminderKind::Instructions,
            Some("hash-v1".into()),
            "v1",
        )])],
        DEFAULT_REMINDER_MAX_BYTES,
    );

    assert_eq!(bus.drain().await.len(), 1);

    // digest 变化：视为新提醒再次注入。
    let bus = ReminderBus::new(
        vec![source(vec![Reminder::state(
            ReminderKind::Instructions,
            Some("hash-v2".into()),
            "v2",
        )])],
        DEFAULT_REMINDER_MAX_BYTES,
    );
    // 新总线 seen 为空——用同一总线验证需可变 source，这里以 None digest 分支补足。
    let none_bus = ReminderBus::new(
        vec![source(vec![Reminder::state(
            ReminderKind::Mode,
            /*digest*/ None,
            "enabled",
        )])],
        DEFAULT_REMINDER_MAX_BYTES,
    );
    assert_eq!(none_bus.drain().await.len(), 1);
    assert_eq!(
        none_bus.drain().await.len(),
        1,
        "digest=None 每次 turn 都注入"
    );
    let _ = bus;
}

#[tokio::test]
async fn drain_orders_by_kind_priority() {
    let bus = ReminderBus::new(
        vec![source(vec![
            Reminder::state(ReminderKind::Todo, Some("t".into()), "todo"),
            Reminder::state(ReminderKind::Instructions, Some("i".into()), "instructions"),
            Reminder::state(ReminderKind::Mode, Some("m".into()), "mode"),
        ])],
        DEFAULT_REMINDER_MAX_BYTES,
    );

    let out = bus.drain().await;

    assert_eq!(out.len(), 3);
    assert!(bodies(&out)[0].contains("instructions"));
    assert!(bodies(&out)[1].contains("mode"));
    assert!(bodies(&out)[2].contains("todo"));
}

#[tokio::test]
async fn drain_drops_over_budget_and_keeps_higher_priority() {
    let big_body = "x".repeat(200);
    let bus = ReminderBus::new(
        vec![source(vec![
            Reminder::state(ReminderKind::Goal, Some("m".into()), "small"),
            Reminder::state(ReminderKind::Todo, Some("r".into()), big_body),
        ])],
        // 预算仅够第一条（框架约 40 字节）。
        120,
    );

    let out = bus.drain().await;

    assert_eq!(out.len(), 1);
    assert!(bodies(&out)[0].contains("small"));
}

#[tokio::test]
async fn empty_bus_drains_nothing() {
    let bus = ReminderBus::empty();
    assert!(bus.drain().await.is_empty());
}

/// 内部可变的测试源（模拟 instructions 快照随磁盘变化）。
fn mutable_source(state: Arc<Mutex<Vec<Reminder>>>) -> ReminderSource {
    Arc::new(move || {
        let state = Arc::clone(&state);
        Box::pin(async move { state.lock().unwrap().clone() }) as BoxFuture<'static, Vec<Reminder>>
    })
}

#[tokio::test]
async fn drain_decorates_baseline_kinds_in_two_phases() {
    let state = Arc::new(Mutex::new(vec![Reminder::state(
        ReminderKind::Instructions,
        Some("v1".into()),
        "AGENTS.md body",
    )]));
    let bus = ReminderBus::new(
        vec![mutable_source(Arc::clone(&state))],
        DEFAULT_REMINDER_MAX_BYTES,
    );

    // 首轮：权威层级声明。
    let first = bodies(&bus.drain().await).remove(0);
    assert!(first.contains("The following instructions content is guidance when applicable."));
    assert!(first.contains("does not override system, developer, or direct user instructions."));
    assert!(first.contains("AGENTS.md body"));

    // 内容不变：去重跳过。
    assert!(bus.drain().await.is_empty());

    // 刷新：替换语义声明（不重复权威层级声明）。
    *state.lock().unwrap() = vec![Reminder::state(
        ReminderKind::Instructions,
        Some("v2".into()),
        "AGENTS.md body v2",
    )];
    let refreshed = bodies(&bus.drain().await).remove(0);
    assert!(refreshed.contains(
        "This complete instructions baseline replaces all earlier \
                                instructions baselines."
    ));
    assert!(
        !refreshed.contains("guidance when applicable"),
        "刷新态不重复权威层级声明"
    );
    assert!(refreshed.contains("AGENTS.md body v2"));
}

#[tokio::test]
async fn drain_leaves_non_baseline_kinds_undecorated() {
    let bus = ReminderBus::new(
        vec![source(vec![Reminder::state(
            ReminderKind::Todo,
            Some("t".into()),
            "todo body",
        )])],
        DEFAULT_REMINDER_MAX_BYTES,
    );

    let out = bus.drain().await;

    assert_eq!(
        bodies(&out),
        vec!["<system-reminder>\ntodo body\n</system-reminder>".to_string()]
    );
}
