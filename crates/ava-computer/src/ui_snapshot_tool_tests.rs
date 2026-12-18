//! `ui_snapshot_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::tool::ToolProgressFn;
use ava_providers::types::ToolCall;
use tokio_util::sync::CancellationToken;

/// 测试辅助：直接执行原生工具，取 `details`（错误降为 message 文本）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments: args };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}) as ToolProgressFn)
        .await
        .map(|r| r.details)
        .map_err(|e| e.message)
}

#[test]
fn definition_schema_and_metadata() {
    let tool = UiSnapshotTool::new(Arc::new(UiState::new()));
    let def = tool.definition();
    assert_eq!(def.name, "UiSnapshot");
    let props = def.input_schema["properties"]
        .as_object()
        .expect("properties object");
    for key in ["target", "app_id", "window_title", "max_depth", "max_elements"] {
        assert!(props.contains_key(key), "missing property {key}");
    }
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "low");
    assert!(!meta.requires_approval);
    assert_eq!(meta.category, "computer");
}

#[tokio::test]
async fn window_target_requires_title_or_app_id() {
    let tool = UiSnapshotTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "target": "window" })).await.unwrap_err();
    assert!(err.contains("app_id"), "err: {err}");
    assert!(err.contains("window_title"), "err: {err}");
}

#[tokio::test]
async fn blank_app_id_falls_back_to_title_requirement() {
    let tool = UiSnapshotTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "target": "window", "app_id": "   " }))
        .await
        .unwrap_err();
    assert!(err.contains("window_title"), "err: {err}");
}

#[tokio::test]
#[ignore = "requires a real Windows interactive desktop session"]
async fn unknown_app_id_reports_listapps_hint() {
    let tool = UiSnapshotTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "target": "window", "app_id": "no-such-app-xyz" }))
        .await
        .unwrap_err();
    assert!(err.contains("ListApps"), "err: {err}");
}

#[tokio::test]
async fn unknown_target_is_rejected() {
    let tool = UiSnapshotTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "target": "printer" })).await.unwrap_err();
    assert!(err.contains("unknown target"), "err: {err}");
}

#[tokio::test]
#[ignore = "requires a real Windows interactive desktop session"]
async fn desktop_snapshot_returns_elements() {
    let tool = UiSnapshotTool::new(Arc::new(UiState::new()));
    let data = run(&tool, json!({ "target": "desktop" })).await.expect("snapshot")["data"]
        .clone();
    assert!(data["element_count"].as_u64().unwrap_or(0) > 0, "data: {data}");
    assert!(data["tree"].as_str().unwrap_or("").contains("ref=1"));
}
