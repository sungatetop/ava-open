//! `interaction` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn validation_rejects_missing_message() {
    let err = validate_ask_user_question_args(&json!({ "schema": { "type": "form" } }))
        .unwrap_err();
    assert!(err.contains("message: must be a non-empty string"), "unexpected: {err}");
}

#[test]
fn validation_rejects_non_object_schema() {
    let err = validate_ask_user_question_args(&json!({
        "message": "hi",
        "schema": "not-an-object"
    }))
    .unwrap_err();
    assert!(err.contains("实际为 string"), "unexpected: {err}");
}

#[test]
fn validation_rejects_truncated_json_string_schema_with_hint() {
    // 对齐线上故障：LLM 把 schema 双重编码为 JSON 字符串且截断（缺收尾 `}`），
    // 校验需给出「期望 object + 实际值预览」的定向错误，供 LLM 下一轮重新生成。
    let err = validate_ask_user_question_args(&json!({
        "message": "hi",
        "schema": "{\"type\": \"form\", \"title\": \"t\", \"fields\": [{\"name\": \"a\"}]"
    }))
    .unwrap_err();
    assert!(err.contains("期望 object"), "unexpected: {err}");
    assert!(err.contains("实际为 string"), "unexpected: {err}");
    assert!(err.contains("不要编码成 JSON 字符串"), "unexpected: {err}");
}

#[test]
fn validation_returns_message_and_schema() {
    let (message, schema) = validate_ask_user_question_args(&json!({
        "message": "hi",
        "schema": {
            "type": "form",
            "title": "表单标题",
            "fields": [{ "name": "goal", "label": "目标", "type": "text" }]
        }
    }))
    .unwrap();
    assert_eq!(message, "hi");
    assert_eq!(schema["type"], "form");
}

/// 测试执行辅助：返回 details（Err 映射回 message，保持旧断言语义）。
async fn run(tool: &AskUserQuestion, arguments: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: "AskUserQuestion".into(), arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

#[tokio::test]
async fn execute_without_asker_returns_unavailable() {
    let tool = AskUserQuestion::new();
    let out = run(&tool, json!({
        "message": "hi",
        "schema": {
            "type": "form",
            "title": "表单标题",
            "fields": [{ "name": "goal", "label": "目标", "type": "text" }]
        }
    }))
    .await
    .unwrap();
    assert_eq!(out["answer"], "");
    assert_eq!(out["error"], "asking isn't available in this surface");
}

#[test]
fn builtin_tools_registers_ask_user_question() {
    use std::sync::Arc;
    use crate::workspace::Workspace;
    let ws = Arc::new(Workspace::new(std::path::Path::new(".")));
    let tools = crate::builtin_tools(ws, crate::jobs::SessionId::new("test"));
    let names: Vec<String> = tools.iter().map(|t| t.definition().name).collect();
    assert!(
        names.iter().any(|n| n == "AskUserQuestion"),
        "expected AskUserQuestion in builtin tools, got: {names:?}"
    );
}
