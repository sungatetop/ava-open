//! `welcome::agent` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::path::PathBuf;
use std::sync::Arc;

use ava_harness::message::{AssistantMessage, StopReason};
use ava_harness::LlmStreamItem;
use ava_providers::types::ContentBlock;
use serde_json::{json, Value};

use super::*;
use crate::assembly::test_support::ScriptedStream;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_welcome_agent_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ctx(allowed: &[&str]) -> WelcomeContext {
    WelcomeContext {
        sessions_brief: "- 重构 agent loop（更新于 2026-11-12）".into(),
        memory_brief: "（暂无记忆）".into(),
        fingerprint: "fp-agent".into(),
        allowed_workspaces: allowed.iter().map(|s| (*s).to_string()).collect(),
        recent_sessions: vec![crate::welcome::WelcomeSessionBrief {
            title: "重构 agent loop".into(),
            updated_at: "2026-11-12T00:00:00Z".into(),
            workspace_path: allowed
                .first()
                .map(|s| (*s).to_string())
                .unwrap_or_default(),
        }],
    }
}

fn agent(dir: &std::path::Path) -> WelcomeAgent {
    WelcomeAgent::new(
        WelcomeStore::new(),
        Arc::new(Mutex::new(ProviderRouter::new())),
        "test-model".into(),
        ava_harness::transcript::UserPartition::public(dir),
    )
}

/// 单次工具调用脚本段（`stop_reason = tool_use`）。
fn tool_use(name: &str, args: Value) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: format!("call-{name}"),
            name: name.into(),
            input: args,
        }],
        stop_reason: StopReason::ToolUse,
        ..AssistantMessage::empty("test-model")
    })]
}

fn text_reply(text: &str) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage::text(
        "test-model",
        text,
    ))]
}

/// 合法 `welcome_generate` 入参（`ws` 为可选的卡片归属）。
fn generate_args(ws: Option<&str>) -> Value {
    let mut first = json!({ "title": "继续重构", "prompt": "请继续重构 agent loop" });
    if let Some(ws) = ws {
        first["workspace_path"] = json!(ws);
    }
    json!({
        "greeting": "继续上周的重构吗？",
        "actions": [
            first,
            { "title": "新任务", "prompt": "帮我规划一个新任务" },
            { "title": "回顾总结", "prompt": "总结上周的工作进展" },
            { "title": "探索学习", "prompt": "介绍一下 Ava 的能力边界" }
        ]
    })
}

fn tool_names(requests: &Arc<Mutex<Vec<ava_harness::LlmRequestContext>>>) -> Vec<String> {
    requests.lock().unwrap()[0]
        .tools
        .iter()
        .map(|t| t.name.clone())
        .collect()
}

#[tokio::test]
#[serial]
async fn query_then_generate_writes_and_succeeds() {
    let dir = tmpdir("ok");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let llm = Arc::new(ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            tool_use("welcome_query", json!({})),
            tool_use("welcome_generate", generate_args(None)),
            text_reply("done"),
        ],
    ));

    let saved = agent(&dir)
        .run_with(ctx(&[]), "test-model".into(), llm)
        .await
        .unwrap();
    assert_eq!(saved.greeting, "继续上周的重构吗？");
    assert_eq!(saved.actions.len(), 4);
    assert_eq!(saved.fingerprint, "fp-agent");
    assert_eq!(
        WelcomeStore::new()
            .load(&ava_harness::transcript::UserPartition::public(&dir))
            .unwrap(),
        saved
    );
    // 无白名单：只挂 welcome_query / welcome_generate（不挂 session 工具）。
    assert_eq!(
        tool_names(&requests),
        vec!["welcome_query", "welcome_generate"]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn whitelist_mounts_session_tools_and_binds_workspace() {
    let dir = tmpdir("whitelist");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let llm = Arc::new(ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            tool_use("welcome_query", json!({})),
            tool_use("welcome_generate", generate_args(Some("/ws/a"))),
            text_reply("done"),
        ],
    ));

    let saved = agent(&dir)
        .run_with(ctx(&["/ws/a"]), "test-model".into(), llm)
        .await
        .unwrap();
    assert_eq!(saved.actions[0].workspace_path.as_deref(), Some("/ws/a"));
    assert_eq!(
        tool_names(&requests),
        vec![
            "welcome_query",
            "welcome_generate",
            "session_search",
            "session_read"
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn missing_generate_call_reports_error() {
    let dir = tmpdir("no_generate");
    let llm = Arc::new(ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![tool_use("welcome_query", json!({})), text_reply("done")],
    ));

    let err = agent(&dir)
        .run_with(ctx(&[]), "test-model".into(), llm)
        .await
        .unwrap_err();
    assert!(err.contains("未调用 welcome_generate"), "{err}");
    assert!(WelcomeStore::new()
        .load(&ava_harness::transcript::UserPartition::public(&dir))
        .is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn rejected_payload_is_retried_and_second_attempt_wins() {
    let dir = tmpdir("retry");
    let llm = Arc::new(ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![
            // 第一次：greeting 为空 → 工具拒绝，不落盘。
            tool_use(
                "welcome_generate",
                json!({ "greeting": "", "actions": generate_args(None)["actions"].clone() }),
            ),
            // 第二次：修正后合法。
            tool_use("welcome_generate", generate_args(None)),
            text_reply("done"),
        ],
    ));

    let saved = agent(&dir)
        .run_with(ctx(&[]), "test-model".into(), llm)
        .await
        .unwrap();
    assert_eq!(saved.greeting, "继续上周的重构吗？");
    assert_eq!(
        WelcomeStore::new()
            .load(&ava_harness::transcript::UserPartition::public(&dir))
            .unwrap(),
        saved
    );

    let _ = std::fs::remove_dir_all(&dir);
}
