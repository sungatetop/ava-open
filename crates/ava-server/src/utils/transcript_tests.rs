//! `transcript` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::collections::HashMap;

use ava_harness::transcript::{TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole};
use serde_json::json;

use super::find_tool_args;

/// 内存构造 transcript item（无 IO）。
fn item(
    uuid: &str,
    parent_uuid: Option<&str>,
    message: Option<TranscriptMessage>,
) -> TranscriptItem {
    TranscriptItem {
        item_type: "message".into(),
        uuid: Some(uuid.into()),
        parent_uuid: parent_uuid.map(String::from),
        message,
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

/// 工具结果 item（Tool 角色 + ToolResult 块）。
fn tool_result_item(uuid: &str, parent_uuid: &str, tool_use_id: &str) -> TranscriptItem {
    item(
        uuid,
        Some(parent_uuid),
        Some(TranscriptMessage {
            role: TranscriptRole::Tool,
            content: vec![
                TranscriptBlock::Text {
                    text: "[result of WebSearch]".into(),
                },
                TranscriptBlock::ToolResult {
                    tool_use_id: tool_use_id.into(),
                    content: "ok".into(),
                    is_error: false,
                    images: Vec::new(),
                    added_tool_names: Vec::new(),
                },
            ],
            source: None,
        }),
    )
}

/// 并行两次 WebSearch 的 assistant item（两个同名 ToolUse 块）。
fn parallel_search_assistant() -> TranscriptItem {
    item(
        "assistant-1",
        Some("user-1"),
        Some(TranscriptMessage {
            role: TranscriptRole::Assistant,
            content: vec![
                TranscriptBlock::Text {
                    text: "查一下".into(),
                },
                TranscriptBlock::ToolUse {
                    id: "call_1".into(),
                    name: "WebSearch".into(),
                    input: json!({ "query": "今日天气" }),
                },
                TranscriptBlock::ToolUse {
                    id: "call_2".into(),
                    name: "WebSearch".into(),
                    input: json!({ "query": "明日天气" }),
                },
            ],
            source: None,
        }),
    )
}

#[test]
fn parallel_same_name_calls_match_by_exact_id() {
    let assistant = parallel_search_assistant();
    let result1 = tool_result_item("result-1", "assistant-1", "call_1");
    let result2 = tool_result_item("result-2", "assistant-1", "call_2");
    let items_by_uuid: HashMap<&str, &TranscriptItem> = HashMap::from([
        ("assistant-1", &assistant),
        ("result-1", &result1),
        ("result-2", &result2),
    ]);

    let args1 = find_tool_args(&result1, Some("WebSearch"), Some("call_1"), &items_by_uuid);
    let args2 = find_tool_args(&result2, Some("WebSearch"), Some("call_2"), &items_by_uuid);
    assert_eq!(args1, Some(json!({ "query": "今日天气" })));
    assert_eq!(args2, Some(json!({ "query": "明日天气" })));
}

#[test]
fn id_present_but_no_id_match_returns_none() {
    // 有 tool_use_id 但链上无同 id 块：不得降级按名错配到兄弟调用。
    let assistant = parallel_search_assistant();
    let result = tool_result_item("result-x", "assistant-1", "call_unknown");
    let items_by_uuid: HashMap<&str, &TranscriptItem> =
        HashMap::from([("assistant-1", &assistant), ("result-x", &result)]);

    let args = find_tool_args(
        &result,
        Some("WebSearch"),
        Some("call_unknown"),
        &items_by_uuid,
    );
    assert_eq!(args, None);
}

#[test]
fn legacy_no_id_falls_back_to_name_match() {
    // 旧数据结果块无 tool_use_id：按工具名兜底（首个同名 ToolUse）。
    let assistant = parallel_search_assistant();
    let legacy = item(
        "result-legacy",
        Some("assistant-1"),
        Some(TranscriptMessage {
            role: TranscriptRole::Tool,
            content: vec![TranscriptBlock::Text {
                text: "[result of WebSearch]".into(),
            }],
            source: None,
        }),
    );
    let items_by_uuid: HashMap<&str, &TranscriptItem> =
        HashMap::from([("assistant-1", &assistant), ("result-legacy", &legacy)]);

    let args = find_tool_args(&legacy, Some("WebSearch"), None, &items_by_uuid);
    assert_eq!(args, Some(json!({ "query": "今日天气" })));
}
