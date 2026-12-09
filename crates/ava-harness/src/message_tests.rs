//! `message` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn stop_reason_from_provider_normalizes() {
    assert_eq!(StopReason::from_provider("stop"), StopReason::EndTurn);
    assert_eq!(StopReason::from_provider("tool_calls"), StopReason::ToolUse);
    assert_eq!(StopReason::from_provider("max_tokens"), StopReason::Length);
    assert_eq!(StopReason::from_provider("error"), StopReason::Error);
    assert_eq!(StopReason::from_provider("aborted"), StopReason::Aborted);
    assert_eq!(StopReason::from_provider("whatever"), StopReason::EndTurn);
}

#[test]
fn assistant_message_collects_tool_calls() {
    let msg = AssistantMessage {
        content: vec![
            ContentBlock::Text { text: "start".into() },
            ContentBlock::ToolUse {
                id: "c1".into(),
                name: "ReadFile".into(),
                input: serde_json::json!({ "path": "a.ts" }),
            },
        ],
        ..AssistantMessage::empty("m")
    };
    let calls = msg.tool_calls();
    assert_eq!(
        calls,
        vec![ToolCall {
            id: "c1".into(),
            name: "ReadFile".into(),
            arguments: serde_json::json!({ "path": "a.ts" }),
        }]
    );
}

#[test]
fn agent_message_json_roundtrips() {
    let msg = AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "ReadFile".into(),
        content: vec![ContentBlock::Text { text: "ok".into() }],
        details: serde_json::json!({ "lines": 3 }),
        is_error: false,
        added_tool_names: vec!["view_image".into()],
    });
    let json = serde_json::to_string(&msg).unwrap_or_default();
    let back: AgentMessage = serde_json::from_str(&json).unwrap_or(AgentMessage::Custom(
        CustomMessage { kind: String::new(), payload: serde_json::Value::Null },
    ));
    assert_eq!(back, msg);
}

#[test]
fn tool_result_message_from_legacy_json_defaults_added_tool_names() {
    // 历史 JSONL transcript 无 added_tool_names 字段：反序列化补空集。
    let legacy = serde_json::json!({
        "ToolResult": {
            "tool_call_id": "c1",
            "tool_name": "ReadFile",
            "content": [{ "type": "text", "text": "ok" }],
            "details": null,
            "is_error": false
        }
    });
    let back: AgentMessage = serde_json::from_value(legacy).unwrap_or(AgentMessage::Custom(
        CustomMessage { kind: String::new(), payload: serde_json::Value::Null },
    ));
    match back {
        AgentMessage::ToolResult(result) => {
            assert_eq!(result.added_tool_names, Vec::<String>::new());
            assert_eq!(result.tool_call_id, "c1");
        }
        other => panic!("expected tool result message, got {other:?}"),
    }
}
