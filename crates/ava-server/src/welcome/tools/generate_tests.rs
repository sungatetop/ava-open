//! `welcome_generate` 工具单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::path::PathBuf;
use std::sync::Arc;

use ava_providers::types::{ContentBlock, ToolCall};

use super::*;

type Written = Arc<Mutex<Option<WelcomeData>>>;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_welcome_generate_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 独立存储 + 上下文 + 共享槽位。
fn fixture(name: &str, allowed: &[&str]) -> (PathBuf, WelcomeStore, WelcomeContext, Written) {
    let dir = tmpdir(name);
    let store = WelcomeStore::new();
    let ctx = WelcomeContext {
        sessions_brief: "（暂无会话）".into(),
        memory_brief: "（暂无记忆）".into(),
        fingerprint: "fp-1".into(),
        allowed_workspaces: allowed.iter().map(|s| (*s).to_string()).collect(),
        recent_sessions: Vec::new(),
    };
    (dir, store, ctx, Arc::new(Mutex::new(None)))
}

/// 执行工具，返回 `(模型面文本, details)`；错误降为 message 文本。
async fn run(
    store: &WelcomeStore,
    partition: &ava_harness::transcript::UserPartition,
    ctx: &WelcomeContext,
    written: &Written,
    args: Value,
) -> Result<(String, Value), String> {
    let tool = WelcomeGenerateTool::new(
        *store,
        ctx.clone(),
        Arc::clone(written),
        partition.clone(),
    );
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| {
            let text = match r.content.first() {
                Some(ContentBlock::Text { text }) => text.clone(),
                _ => String::new(),
            };
            (text, r.details)
        })
        .map_err(|e| e.message)
}

/// 4 张合法卡片入参。
fn four_cards(ws: Option<&str>) -> Value {
    let mut first = json!({ "title": "继续重构", "prompt": "请继续重构 agent loop" });
    if let Some(ws) = ws {
        first["workspace_path"] = json!(ws);
    }
    json!([
        first,
        { "title": "新任务", "prompt": "帮我规划一个新任务" },
        { "title": "回顾总结", "prompt": "总结上周的工作进展" },
        { "title": "探索学习", "prompt": "介绍一下 Ava 的能力边界" }
    ])
}

/// 测试用公共分区（未登录态对齐公共根落盘）。
fn pub_partition(dir: &std::path::Path) -> ava_harness::transcript::UserPartition {
    ava_harness::transcript::UserPartition::public(dir)
}

#[tokio::test]
#[serial]
async fn writes_valid_payload_to_disk_and_slot() {
    let (dir, store, ctx, written) = fixture("ok", &["C:\\ws\\a"]);
    let args =
        json!({ "greeting": "继续上周的重构吗？", "actions": four_cards(Some("C:\\ws\\a")) });

    let (text, details) = run(&store, &pub_partition(&dir), &ctx, &written, args).await.unwrap();
    assert!(
        text.contains("4 张卡片（1 张带工作空间归属）"),
        "摘要: {text}"
    );
    assert_eq!(details["fingerprint"], json!("fp-1"));

    let saved = store.load(&pub_partition(&dir)).unwrap();
    assert_eq!(saved.greeting, "继续上周的重构吗？");
    assert_eq!(saved.actions.len(), 4);
    assert_eq!(
        saved.actions[0].workspace_path.as_deref(),
        Some("C:\\ws\\a")
    );
    assert_eq!(saved.fingerprint, "fp-1");
    assert!(chrono::DateTime::parse_from_rfc3339(&saved.generated_at).is_ok());
    assert_eq!(written.lock().unwrap().as_ref(), Some(&saved));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn empty_greeting_is_rejected_without_writing() {
    let (dir, store, ctx, written) = fixture("empty", &[]);
    let args = json!({ "greeting": "   ", "actions": four_cards(None) });

    let err = run(&store, &pub_partition(&dir), &ctx, &written, args).await.unwrap_err();
    assert!(err.contains("'greeting' 不能为空"), "{err}");
    assert!(!store.path(&pub_partition(&dir)).exists());
    assert!(written.lock().unwrap().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn empty_actions_are_rejected() {
    let (dir, store, ctx, written) = fixture("no_actions", &[]);
    let err = run(
        &store,
        &pub_partition(&dir),
        &ctx,
        &written,
        json!({ "greeting": "你好", "actions": [] }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("'actions' 必须是非空数组"), "{err}");
    assert!(!store.path(&pub_partition(&dir)).exists());

    // 全部条目缺字段同样拒绝（不落盘）。
    let err = run(
        &store,
        &pub_partition(&dir),
        &ctx,
        &written,
        json!({ "greeting": "你好", "actions": [{ "title": " ", "prompt": "x" }] }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("全部缺少 title/prompt"), "{err}");
    assert!(!store.path(&pub_partition(&dir)).exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn out_of_whitelist_workspace_is_degraded_not_rejected() {
    let (dir, store, ctx, written) = fixture("ws_guard", &["C:\\ws\\a"]);
    let args = json!({
        "greeting": "你好",
        "actions": [
            { "title": "编造路径", "prompt": "做点什么", "workspace_path": "C:\\ws\\evil" },
            { "title": "合法路径", "prompt": "继续上次工作", "workspace_path": "C:\\ws\\a" }
        ]
    });

    let (text, _) = run(&store, &pub_partition(&dir), &ctx, &written, args).await.unwrap();
    assert!(text.contains("不在允许列表"), "{text}");
    let saved = store.load(&pub_partition(&dir)).unwrap();
    assert_eq!(saved.actions[0].workspace_path, None);
    assert_eq!(
        saved.actions[1].workspace_path.as_deref(),
        Some("C:\\ws\\a")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn fewer_actions_are_padded_with_defaults() {
    let (dir, store, ctx, written) = fixture("pad", &[]);
    let args = json!({
        "greeting": "你好",
        "actions": [
            { "title": "自定义一", "prompt": "指令一" },
            { "title": "自定义二", "prompt": "指令二" }
        ]
    });

    let _ = run(&store, &pub_partition(&dir), &ctx, &written, args).await.unwrap();
    let saved = store.load(&pub_partition(&dir)).unwrap();
    assert_eq!(saved.actions.len(), 4);
    assert_eq!(saved.actions[0].title, "自定义一");
    assert_eq!(saved.actions[2], defaults().actions[2]);
    assert_eq!(saved.actions[3], defaults().actions[3]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn overlong_fields_are_truncated_by_chars() {
    let (dir, store, ctx, written) = fixture("truncate", &[]);
    let args = json!({
        "greeting": "长".repeat(60),
        "actions": [{ "title": "t".repeat(30), "prompt": "p".repeat(200) }]
    });

    let _ = run(&store, &pub_partition(&dir), &ctx, &written, args).await.unwrap();
    let saved = store.load(&pub_partition(&dir)).unwrap();
    assert_eq!(saved.greeting.chars().count(), 41); // 40 + 省略号
    assert_eq!(saved.actions[0].title.chars().count(), 21);
    assert_eq!(saved.actions[0].prompt.chars().count(), 121);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn previous_greeting_is_head_inserted_for_dedup() {
    let (dir, store, ctx, written) = fixture("recent", &[]);
    let mut prev = defaults();
    prev.greeting = "上一版问候".into();
    prev.recent_greetings = (1..10).map(|i| format!("历史{i}")).collect();
    store.save_atomic(&prev, &pub_partition(&dir)).unwrap();

    let args = json!({
        "greeting": "新的问候",
        "actions": [{ "title": "一", "prompt": "指令" }]
    });
    let _ = run(&store, &pub_partition(&dir), &ctx, &written, args).await.unwrap();

    let saved = store.load(&pub_partition(&dir)).unwrap();
    assert_eq!(saved.recent_greetings.len(), 5);
    assert_eq!(saved.recent_greetings[0], "上一版问候");
    assert_eq!(saved.recent_greetings[1], "历史1");

    let _ = std::fs::remove_dir_all(&dir);
}
