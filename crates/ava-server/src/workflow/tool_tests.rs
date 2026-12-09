//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serial_test::serial;

fn temp_workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_workflow_tool_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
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
async fn save_writes_named_file_and_reports_path() {
    let ws = temp_workspace("save_ok");
    let tool = WorkflowSaveTool::new(ws.clone());
    let result = run(
        &tool,
        json!({
            "program": {
                "name": "code-review",
                "description": "评审",
                "steps": [{ "kind": "log", "message": "hi" }],
            }
        }),
    )
    .await
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(result["ok"], json!(true));
    assert_eq!(result["name"], json!("code-review"));
    let path = result["path"]
        .as_str()
        .unwrap_or_else(|| panic!("path missing"));
    assert!(std::path::Path::new(path).exists(), "file must be written");
    let loaded = WorkflowService::load_named(&ws, "code-review").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(loaded.name, "code-review");

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
#[serial]
async fn save_rejects_missing_or_invalid_program() {
    let ws = temp_workspace("save_bad");
    let tool = WorkflowSaveTool::new(ws.clone());

    // 缺 program / 非对象 / 缺必填字段 / 语义非法（重复步骤 id）。
    assert!(run(&tool, json!({})).await.is_err());
    assert!(run(&tool, json!({ "program": "not-an-object" }))
        .await
        .is_err());
    assert!(run(&tool, json!({ "program": { "steps": [] } }))
        .await
        .is_err());
    let duplicated = json!({
        "program": {
            "name": "dup",
            "steps": [
                { "kind": "agent", "id": "x", "prompt": "a" },
                { "kind": "agent", "id": "x", "prompt": "b" },
            ],
        }
    });
    let error = run(&tool, duplicated).await.unwrap_err();
    assert!(
        error.contains("duplicate step id"),
        "unexpected error: {error}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}
