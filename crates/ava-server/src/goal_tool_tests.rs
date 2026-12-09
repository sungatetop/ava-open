#![allow(deprecated)]
//! `goal_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::path::Path;
use std::sync::Arc;

fn tmp_store(tag: &str) -> GoalStore {
    let dir = std::env::temp_dir().join(format!("ava_goaltool_{}_{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&dir);
    GoalStore::new(&dir, Path::new("/tmp/goal-tool-ws"), None)
}

/// 测试辅助：直接执行原生工具，取 `details`（错误降为 message 文本）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|e| e.message)
}

#[tokio::test]
#[serial]
async fn get_goal_none_when_absent() {
    let tool = GetGoalTool::new(tmp_store("absent"));
    let out = run(&tool, json!({})).await.unwrap();
    assert_eq!(out["goal"], Value::Null);
}

#[tokio::test]
#[serial]
async fn get_goal_returns_snapshot() {
    let store = tmp_store("snapshot");
    let mut g = ava_harness::transcript::goal::GoalState::new("build feature".into(), Some(1000));
    g.increment_turns();
    store.save(&g).unwrap();
    let tool = GetGoalTool::new(store);
    let out = run(&tool, json!({})).await.unwrap();
    assert_eq!(out["goal"]["objective"], "build feature");
    assert_eq!(out["goal"]["status"], "Active");
    assert_eq!(out["goal"]["turns_executed"], 1);
}

#[tokio::test]
#[serial]
async fn update_complete_marks_done() {
    let store = tmp_store("complete");
    store
        .save(&ava_harness::transcript::goal::GoalState::new(
            "g".into(),
            None,
        ))
        .unwrap();
    let tool = UpdateGoalTool::new(store.clone());
    let out = run(&tool, json!({ "status": "complete" })).await.unwrap();
    assert_eq!(out["ok"], true);
    let loaded = store.load().unwrap();
    assert_eq!(loaded.status, GoalStatus::Complete);
}

#[tokio::test]
#[serial]
async fn update_blocked_three_strikes() {
    let store = tmp_store("blocked");
    store
        .save(&ava_harness::transcript::goal::GoalState::new(
            "g".into(),
            None,
        ))
        .unwrap();
    let tool = UpdateGoalTool::new(store);
    for _ in 0..2 {
        let out = run(&tool, json!({ "status": "blocked", "reason": "no creds" }))
            .await
            .unwrap();
        assert_eq!(out["blocked"], false);
    }
    let out = run(&tool, json!({ "status": "blocked", "reason": "no creds" }))
        .await
        .unwrap();
    assert_eq!(out["blocked"], true);
}

#[tokio::test]
#[serial]
async fn update_unknown_status_errors() {
    let store = tmp_store("unknown");
    store
        .save(&ava_harness::transcript::goal::GoalState::new(
            "g".into(),
            None,
        ))
        .unwrap();
    let tool = UpdateGoalTool::new(store);
    assert!(run(&tool, json!({ "status": "bogus" })).await.is_err());
}

#[tokio::test]
#[serial]
async fn create_goal_persists_without_budget() {
    let store = tmp_store("create_default");
    let tool = CreateGoalTool::new(store.clone());
    let out = run(&tool, json!({ "objective": "  把测试覆盖率提上来  " }))
        .await
        .unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["goal"]["objective"], "把测试覆盖率提上来");
    assert_eq!(out["goal"]["status"], "Active");
    assert_eq!(out["goal"]["token_budget"], Value::Null);
    assert_eq!(store.load().unwrap().objective, "把测试覆盖率提上来");
}

#[tokio::test]
#[serial]
async fn create_goal_honours_explicit_budget() {
    let store = tmp_store("create_budget");
    let tool = CreateGoalTool::new(store);
    let out = run(&tool, json!({ "objective": "g", "token_budget": 5000 }))
        .await
        .unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["goal"]["token_budget"], 5000);
}

#[tokio::test]
#[serial]
async fn create_goal_rejects_when_active_goal_exists() {
    let store = tmp_store("create_blocked");
    store
        .save(&ava_harness::transcript::goal::GoalState::new(
            "existing".into(),
            Some(100),
        ))
        .unwrap();
    let tool = CreateGoalTool::new(store.clone());
    let error = run(&tool, json!({ "objective": "new" })).await.unwrap_err();
    assert!(
        error.contains("non-complete goal already exists"),
        "{error}"
    );
    assert_eq!(store.load().unwrap().objective, "existing");
}

#[tokio::test]
#[serial]
async fn create_goal_replaces_completed_goal() {
    let store = tmp_store("create_replace");
    store
        .save(&ava_harness::transcript::goal::GoalState::new(
            "old".into(),
            None,
        ))
        .unwrap();
    let update = UpdateGoalTool::new(store.clone());
    run(&update, json!({ "status": "complete" })).await.unwrap();
    let tool = CreateGoalTool::new(store.clone());
    let out = run(&tool, json!({ "objective": "new" })).await.unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(store.load().unwrap().objective, "new");
}

#[tokio::test]
#[serial]
async fn create_goal_requires_non_empty_objective() {
    let tool = CreateGoalTool::new(tmp_store("create_empty"));
    assert!(run(&tool, json!({})).await.is_err());
    assert!(run(&tool, json!({ "objective": "   " })).await.is_err());
}

#[tokio::test]
#[serial]
async fn create_goal_rejects_overlong_objective() {
    let tool = CreateGoalTool::new(tmp_store("create_long"));
    let objective = "x".repeat(MAX_OBJECTIVE_CHARS + 1);
    assert!(run(&tool, json!({ "objective": objective })).await.is_err());
}
