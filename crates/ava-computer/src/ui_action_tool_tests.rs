//! `ui_action_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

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
    let tool = UiActionTool::new(Arc::new(UiState::new()));
    let def = tool.definition();
    assert_eq!(def.name, "UiAction");
    let actions = def.input_schema["properties"]["action"]["enum"]
        .as_array()
        .expect("action enum");
    let names: Vec<&str> = actions.iter().filter_map(|v| v.as_str()).collect();
    for expected in [
        "click", "set_value", "toggle", "expand", "collapse", "select", "scroll", "focus",
    ] {
        assert!(names.contains(&expected), "missing action {expected}");
    }
    let required = def.input_schema["required"].as_array().expect("required");
    let required: Vec<&str> = required.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(required, ["action", "ref"]);
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "high");
    assert!(meta.requires_approval);
    assert_eq!(meta.category, "computer");
}

#[tokio::test]
async fn unknown_ref_gives_guidance_without_uia_call() {
    let tool = UiActionTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "action": "click", "ref": 999 }))
        .await
        .unwrap_err();
    assert!(err.contains("unknown ref 999"), "err: {err}");
    assert!(err.contains("UiSnapshot"), "err: {err}");
}

#[tokio::test]
async fn set_value_requires_value() {
    let tool = UiActionTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "action": "set_value", "ref": 1 }))
        .await
        .unwrap_err();
    assert!(err.contains("'value' is required"), "err: {err}");
}

#[tokio::test]
async fn scroll_requires_direction() {
    let tool = UiActionTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({ "action": "scroll", "ref": 1 }))
        .await
        .unwrap_err();
    assert!(err.contains("'direction'"), "err: {err}");
}

#[tokio::test]
async fn missing_action_and_ref_are_rejected() {
    let tool = UiActionTool::new(Arc::new(UiState::new()));
    let err = run(&tool, json!({})).await.unwrap_err();
    assert!(err.contains("'action' is required"), "err: {err}");
    let err = run(&tool, json!({ "action": "click" })).await.unwrap_err();
    assert!(err.contains("'ref' is required"), "err: {err}");
}
