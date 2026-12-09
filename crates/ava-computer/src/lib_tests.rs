//! `lib` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::tool::ToolProgressFn;
use ava_providers::types::ToolCall;
use serde_json::json;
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
fn computer_definition_has_all_actions() {
    let tool = ComputerTool::new(std::env::temp_dir());
    let def = tool.definition();
    assert_eq!(def.name, "computer");
    let actions = def.input_schema["properties"]["action"]["enum"]
        .as_array()
        .expect("action enum");
    let names: Vec<&str> = actions.iter().filter_map(|v| v.as_str()).collect();
    for expected in [
        "key", "type", "mouse_move", "left_click", "left_click_drag", "right_click",
        "middle_click", "double_click", "screenshot", "cursor_position", "scroll", "wait",
    ] {
        assert!(names.contains(&expected), "missing action {expected}");
    }
}

#[test]
fn computer_metadata_is_high_risk() {
    let tool = ComputerTool::new(std::env::temp_dir());
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "high");
    assert!(meta.requires_approval);
    assert_eq!(meta.category, "computer");
}

#[tokio::test]
async fn computer_requires_action() {
    let tool = ComputerTool::new(std::env::temp_dir());
    let err = run(&tool, json!({})).await.unwrap_err();
    assert!(err.contains("action"), "err: {err}");
}

#[test]
fn computer_use_definition_and_metadata() {
    let tool = ComputerUseTool::new(Arc::new(StubHost));
    let def = tool.definition();
    assert_eq!(def.name, "ComputerUse");
    assert!(def.input_schema["properties"]["task_description"].is_object());
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "high");
    assert!(meta.requires_approval);
}

struct StubHost;
impl ava_harness::agents::SubAgentHost for StubHost {
    fn run<'a>(
        &'a self,
        _prompt: &'a str,
        _opts: ava_harness::agents::SubAgentOptions,
        _on_progress: Option<ava_harness::agents::SubAgentProgressFn>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ava_harness::agents::SubAgentResult, String>> + Send + 'a>,
    > {
        Box::pin(async { unimplemented!("not needed for definition test") })
    }
}