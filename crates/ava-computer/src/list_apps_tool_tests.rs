//! `list_apps_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::sync::Arc;

use ava_harness::tool::ToolProgressFn;
use ava_providers::types::ToolCall;

/// 测试辅助：直接执行原生工具，取 `details`（错误降为 message 文本）。
async fn run(tool: &dyn AgentTool) -> Result<serde_json::Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({}),
    };
    tool.execute(
        &call,
        &CancellationToken::new(),
        Arc::new(|_| {}) as ToolProgressFn,
    )
    .await
    .map(|r| r.details)
    .map_err(|e| e.message)
}

#[test]
fn definition_schema_and_metadata() {
    let tool = ListAppsTool::new();
    let def = tool.definition();
    assert_eq!(def.name, "ListApps");
    assert!(def.input_schema["properties"]
        .as_object()
        .is_some_and(serde_json::Map::is_empty));
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "low");
    assert!(!meta.requires_approval);
    assert_eq!(meta.category, "computer");
}

#[tokio::test]
async fn cancelled_call_returns_cancelled_flag() {
    let tool = ListAppsTool::new();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let call = ToolCall {
        id: "t".into(),
        name: "ListApps".into(),
        arguments: json!({}),
    };
    let outcome = tool
        .execute(&call, &cancel, Arc::new(|_| {}) as ToolProgressFn)
        .await
        .expect("cancelled call still succeeds");
    assert_eq!(outcome.details["cancelled"], true);
}

#[tokio::test]
#[ignore = "requires a real Windows interactive desktop session"]
async fn lists_at_least_one_app() {
    let data = run(&ListAppsTool::new()).await.expect("list apps");
    let data = &data["data"];
    assert!(data["app_count"].as_u64().unwrap_or(0) > 0, "data: {data}");
    let first = &data["apps"][0];
    assert!(first["app_id"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(first["window_count"].as_u64().unwrap_or(0) >= 1);
}
