//! `welcome_query` 工具单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::path::PathBuf;
use std::sync::Arc;

use ava_harness::transcript::UserPartition;
use ava_providers::types::{ContentBlock, ToolCall};

use super::*;
use crate::welcome::{WelcomeData, WelcomeSessionBrief};

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_welcome_query_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ctx(allowed: &[&str], sessions: Vec<WelcomeSessionBrief>) -> WelcomeContext {
    WelcomeContext {
        sessions_brief: "（见 recent_sessions）".into(),
        memory_brief: "（暂无记忆）".into(),
        fingerprint: "fp-current".into(),
        allowed_workspaces: allowed.iter().map(|s| (*s).to_string()).collect(),
        recent_sessions: sessions,
    }
}

fn session(title: &str, ws: &str) -> WelcomeSessionBrief {
    WelcomeSessionBrief {
        title: title.into(),
        updated_at: "2026-11-13T00:00:00Z".into(),
        workspace_path: ws.into(),
    }
}

fn cached(greeting: &str, fingerprint: &str) -> WelcomeData {
    WelcomeData {
        greeting: greeting.into(),
        actions: crate::welcome::defaults().actions,
        generated_at: chrono::Utc::now().to_rfc3339(),
        fingerprint: fingerprint.into(),
        recent_greetings: vec!["更早的问候".into()],
    }
}

/// 执行工具，返回 `(模型面文本, details)`；错误降为 message 文本。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<(String, Value), String> {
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

#[tokio::test]
#[serial]
async fn no_cache_reports_stale_and_whitelist() {
    let dir = tmpdir("none");
    let store = WelcomeStore::new();
    let tool = WelcomeQueryTool::new(
        store,
        ctx(&["C:\\ws\\a"], vec![session("会话一", "C:\\ws\\a")]),
        UserPartition::public(&dir),
    );

    let (text, details) = run(&tool, json!({})).await.unwrap();
    assert_eq!(details["source"], json!("none"));
    assert_eq!(details["stale"], json!(true));
    assert_eq!(details["fingerprint"], json!("fp-current"));
    assert_eq!(details["allowed_workspaces"], json!(["C:\\ws\\a"]));
    assert_eq!(details["recent_sessions"].as_array().unwrap().len(), 1);
    assert!(details["recent_greetings"].as_array().unwrap().is_empty());
    assert!(text.contains("（暂无缓存"));
    assert!(text.contains("C:\\ws\\a"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn fresh_cache_reports_not_stale_and_recent_greetings() {
    let dir = tmpdir("fresh");
    let store = WelcomeStore::new();
    store
        .save_atomic(
            &cached("上一版问候", "fp-current"),
            &ava_harness::transcript::UserPartition::public(&dir),
        )
        .unwrap();
    let tool = WelcomeQueryTool::new(store, ctx(&[], Vec::new()), UserPartition::public(&dir));

    let (_, details) = run(&tool, json!({})).await.unwrap();
    assert_eq!(details["source"], json!("cached"));
    assert_eq!(details["stale"], json!(false));
    assert_eq!(
        details["recent_greetings"],
        json!(["上一版问候", "更早的问候"])
    );
    // 无白名单时提示所有卡片不带归属。
    assert_eq!(details["current"]["actions"].as_array().unwrap().len(), 4);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn fingerprint_drift_marks_stale() {
    let dir = tmpdir("stale");
    let store = WelcomeStore::new();
    store
        .save_atomic(
            &cached("旧问候", "fp-old"),
            &ava_harness::transcript::UserPartition::public(&dir),
        )
        .unwrap();
    let tool = WelcomeQueryTool::new(store, ctx(&[], Vec::new()), UserPartition::public(&dir));
    let (_, details) = run(&tool, json!({})).await.unwrap();
    assert_eq!(details["stale"], json!(true));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn sessions_can_be_limited_or_omitted() {
    let dir = tmpdir("limit");
    let store = WelcomeStore::new();
    let sessions = vec![
        session("会话一", "C:\\ws\\a"),
        session("会话二", "C:\\ws\\b"),
        session("会话三", "C:\\ws\\c"),
    ];
    let tool = WelcomeQueryTool::new(
        store,
        ctx(&["C:\\ws\\a", "C:\\ws\\b", "C:\\ws\\c"], sessions),
        UserPartition::public(&dir),
    );

    let (_, details) = run(&tool, json!({ "limit": 2 })).await.unwrap();
    assert_eq!(details["recent_sessions"].as_array().unwrap().len(), 2);

    let (_, details) = run(&tool, json!({ "include_sessions": false }))
        .await
        .unwrap();
    assert!(details["recent_sessions"].as_array().unwrap().is_empty());

    // 超上限按 20 钳制（3 条会话全返回）。
    let (_, details) = run(&tool, json!({ "limit": 999 })).await.unwrap();
    assert_eq!(details["recent_sessions"].as_array().unwrap().len(), 3);

    let _ = std::fs::remove_dir_all(&dir);
}
