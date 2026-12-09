//! `transcript` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::message::{AssistantMessage, CustomMessage, ToolResultMessage, UserMessage};
use ava_harness::AgentToolResult;
use ava_harness::TurnReason;
use serial_test::serial;

fn temp_session(tag: &str) -> Session {
    let dir = std::env::temp_dir().join(format!("ava_bridges_tx_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Session::start(&dir, &dir).unwrap()
}

fn emit(bridge: &TranscriptBridge, events: Vec<AgentEvent>) {
    let sink = bridge.sink();
    for event in events {
        sink(event);
    }
}

#[test]
#[serial]
fn full_turn_persists_with_parent_linkage_and_usage() {
    let bridge = TranscriptBridge::new(temp_session("full"), Some("Ava".into()));
    let assistant = AssistantMessage {
        content: vec![
            ContentBlock::Text {
                text: "我查两个文件".into(),
            },
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "ReadFile".into(),
                input: serde_json::json!({"path": "a"}),
            },
            ContentBlock::ToolUse {
                id: "t2".into(),
                name: "ReadFile".into(),
                input: serde_json::json!({"path": "b"}),
            },
        ],
        ..AssistantMessage::empty("model-a")
    };
    emit(
        &bridge,
        vec![
            AgentEvent::MessageEnd {
                message: AgentMessage::user_text("帮我看看"),
            },
            AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(assistant),
            },
            AgentEvent::ToolExecutionEnd {
                turn: 1,
                step: 1,
                tool_call_id: "t1".into(),
                tool_name: "ReadFile".into(),
                result: AgentToolResult::text("内容 A"),
                is_error: false,
            },
            AgentEvent::ToolExecutionEnd {
                turn: 1,
                step: 2,
                tool_call_id: "t2".into(),
                tool_name: "ReadFile".into(),
                result: AgentToolResult::text_with_images(
                    "截图",
                    vec!["data:image/png;base64,QQ".into()],
                ),
                is_error: false,
            },
            AgentEvent::TurnEnd {
                turn: 1,
                reason: TurnReason::Completed,
            },
        ],
    );
    // run 终态 result item：由调用方（M10 复合 sink）显式触发（每 run 一条）。
    bridge.record_run_result(
        "completed",
        Some(TranscriptContextUsage {
            used_tokens: 100,
            max_tokens: 4096,
            used_percent: 2,
        }),
        None,
    );

    let items = bridge.lock_session().items.clone();
    let types: Vec<&str> = items.iter().map(|i| i.item_type.as_str()).collect();
    assert_eq!(
        types,
        vec!["user", "assistant", "assistant", "assistant", "result"]
    );
    // user：正文 + agent_name 定格。
    assert_eq!(items[0].agent_name.as_deref(), Some("Ava"));
    // 并行工具结果 parent_uuid 均归位到发起 assistant 的 uuid。
    let assistant_uuid = items[1].uuid.clone().unwrap();
    assert_eq!(
        items[2].parent_uuid.as_deref(),
        Some(assistant_uuid.as_str())
    );
    assert_eq!(
        items[3].parent_uuid.as_deref(),
        Some(assistant_uuid.as_str())
    );
    // 媒体结果图片结构化进 images。
    let ava_harness::transcript::TranscriptBlock::ToolResult { images, .. } =
        &items[3].message.as_ref().unwrap().content[0]
    else {
        panic!("expected tool result block");
    };
    assert_eq!(images, &vec!["data:image/png;base64,QQ".to_string()]);
    // result item：status + usage 快照（90+10=100，4096 → 2%）。
    assert_eq!(items[4].result.as_deref(), Some("completed"));
    assert_eq!(
        items[4].context_usage,
        Some(TranscriptContextUsage {
            used_tokens: 100,
            max_tokens: 4096,
            used_percent: 2
        })
    );
}

#[test]
#[serial]
fn roundtrip_history_matches_persisted_projection() {
    let bridge = TranscriptBridge::new(temp_session("round"), None);
    emit(
        &bridge,
        vec![
            AgentEvent::MessageEnd {
                message: AgentMessage::user_text("第一问"),
            },
            AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(AssistantMessage {
                    content: vec![ContentBlock::Text {
                        text: "第一答".into(),
                    }],
                    ..AssistantMessage::empty("m")
                }),
            },
        ],
    );
    let items = bridge.lock_session().items.clone();
    let history = super::super::history::items_to_agent_messages(&items);
    assert_eq!(
        history,
        vec![
            AgentMessage::User(UserMessage {
                content: vec![InputContentBlock::Text {
                    text: "第一问".into()
                }],
                meta: false,
                queue_id: None,
            }),
            AgentMessage::Assistant(AssistantMessage {
                content: vec![ContentBlock::Text {
                    text: "第一答".into()
                }],
                ..AssistantMessage::empty("")
            }),
        ]
    );
}

#[test]
#[serial]
fn custom_message_persists_as_notice() {
    let bridge = TranscriptBridge::new(temp_session("custom"), None);
    emit(
        &bridge,
        vec![AgentEvent::MessageEnd {
            message: AgentMessage::Custom(CustomMessage {
                kind: "interrupted".into(),
                payload: serde_json::Value::Null,
            }),
        }],
    );
    let items = bridge.lock_session().items.clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].item_type, "notice");
    assert_eq!(items[0].subtype.as_deref(), Some("interrupted"));
    assert_eq!(
        items[0].message.as_ref().unwrap().role,
        ava_harness::transcript::TranscriptRole::Notice
    );
}

#[test]
#[serial]
fn tool_result_message_end_is_skipped_no_double_write() {
    let bridge = TranscriptBridge::new(temp_session("skip"), None);
    emit(
        &bridge,
        vec![
            AgentEvent::MessageEnd {
                message: AgentMessage::ToolResult(ToolResultMessage {
                    tool_call_id: "t1".into(),
                    tool_name: "ReadFile".into(),
                    content: vec![],
                    details: serde_json::Value::Null,
                    is_error: false,
                    added_tool_names: Vec::new(),
                }),
            },
            AgentEvent::ToolExecutionEnd {
                turn: 1,
                step: 1,
                tool_call_id: "t1".into(),
                tool_name: "ReadFile".into(),
                result: AgentToolResult::text("内容"),
                is_error: false,
            },
        ],
    );
    let items = bridge.lock_session().items.clone();
    assert_eq!(
        items.len(),
        1,
        "MessageEnd(ToolResult) 跳过，仅 ToolExecutionEnd 落盘"
    );
}
