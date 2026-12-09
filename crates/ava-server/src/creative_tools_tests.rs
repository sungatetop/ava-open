//! `creative_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use serial_test::serial;

/// 空配置的 CreativeManager（临时目录，无 provider/任务默认值）。
fn manager(tag: &str) -> Arc<CreativeManager> {
    let dir =
        std::env::temp_dir().join(format!("ava_creative_tools_{}_{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&dir);
    Arc::new(CreativeManager::new(dir.join("assets")))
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

#[test]
#[serial]
fn tools_cover_all_task_specs() {
    let tools = CreativeTools::new(manager("count")).tools();
    assert_eq!(tools.len(), ALL_TASKS.len());
    assert_eq!(tools[0].definition().name, "TextToImage");
    assert_eq!(tools[0].definition().input_schema["required"][0], "prompt");
}

#[tokio::test]
#[serial]
async fn missing_required_param_errors() {
    let tools = CreativeTools::new(manager("required")).tools();
    let err = run(tools[0].as_ref(), json!({})).await.unwrap_err();
    assert_eq!(err, "prompt is required");
}

#[tokio::test]
#[serial]
async fn no_provider_configured_errors() {
    let tools = CreativeTools::new(manager("noprovider")).tools();
    let err = run(tools[0].as_ref(), json!({ "prompt": "cat" }))
        .await
        .unwrap_err();
    assert_eq!(err, "no creative provider configured");
}

#[tokio::test]
#[serial]
async fn cancelled_returns_marker() {
    let tools = CreativeTools::new(manager("cancelled")).tools();
    let call = ToolCall {
        id: "t".into(),
        name: tools[0].definition().name,
        arguments: json!({}),
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = tools[0]
        .execute(&call, &cancel, Arc::new(|_| {}))
        .await
        .unwrap();
    assert_eq!(out.details["cancelled"], true);
}
