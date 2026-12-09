//! `pricing` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::message::{AssistantMessage, CustomMessage, ToolResultMessage, UserMessage};
use ava_providers::types::{ToolResultContentBlock, Usage};

#[test]
fn text_user_message_estimates_bytes_over_four() {
    let text = "hello world"; // 11 字节
    let msg = AgentMessage::User(UserMessage::text(text));
    assert_eq!(approx_message_tokens(&msg), (text.len() / 4) as u32);
}

#[test]
fn image_block_counts_flat_estimate() {
    let msg = AgentMessage::User(UserMessage {
        content: vec![
            InputContentBlock::Text { text: "look".into() },
            InputContentBlock::Image { image_url: "data:image/png;base64,AAAA".into() },
        ],
        meta: false,
        queue_id: None,
    });
    // 4 字节文本 / 4 = 1 + 单图封顶 2048。
    assert_eq!(approx_message_tokens(&msg), 1 + IMAGE_TOKEN_ESTIMATE);
}

#[test]
fn tool_result_counts_text_and_images() {
    let make = |content: Vec<ContentBlock>| {
        AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "shot".into(),
            content,
            details: serde_json::Value::Null,
            is_error: false,
            added_tool_names: Vec::new(),
        })
    };
    let msg = make(vec![ContentBlock::Text { text: "done".into() }]);
    let with_images = make(vec![
        ContentBlock::Text { text: "done".into() },
        ContentBlock::Image { image_url: "data:image/png;base64,AA".into() },
        ContentBlock::Image { image_url: "data:image/png;base64,BB".into() },
    ]);
    // tool_result 保守口径：max(4 字符/2, 4/4) = 2。
    assert_eq!(approx_message_tokens(&msg), 2);
    assert_eq!(approx_message_tokens(&with_images), 2 + 2 * IMAGE_TOKEN_ESTIMATE);
}

#[test]
fn tool_result_flat_content_counts_images_from_tool_result_block() {
    // User 消息里内嵌 ToolResult 块（InputContentBlock::ToolResult 变体）。
    let msg = AgentMessage::User(UserMessage {
        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
            tool_use_id: "c1".into(),
            content: "abcdefgh".into(), // 8 字节
            images: vec!["data:image/png;base64,x".into()],
            is_error: false,
        })],
        meta: false,
        queue_id: None,
    });
    // tool_result 保守口径：max(8 字符/2, 8/4) = 4。
    assert_eq!(approx_message_tokens(&msg), 4 + IMAGE_TOKEN_ESTIMATE);
}

#[test]
fn tool_use_counts_name_and_serialized_input() {
    let input = serde_json::json!({ "path": "a.ts" });
    let msg = AgentMessage::Assistant(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: "ReadFile".into(),
            input,
        }],
        ..AssistantMessage::empty("m")
    });
    // name 8 ASCII/4 = 2；input JSON 序列化 16 ASCII，JSON 口径 3:1 = 5。
    assert_eq!(approx_message_tokens(&msg), 2 + 5);
}

#[test]
fn custom_message_estimates_zero() {
    let msg = AgentMessage::Custom(CustomMessage {
        kind: "ui-notice".into(),
        payload: serde_json::json!({ "big": "x".repeat(10_000) }),
    });
    assert_eq!(approx_message_tokens(&msg), 0);
}

#[test]
fn messages_tokens_sums() {
    let msgs = vec![
        AgentMessage::user_text("1234"), // 1
        AgentMessage::user_text("12345678"), // 2
        AgentMessage::Custom(CustomMessage {
            kind: "k".into(),
            payload: serde_json::Value::Null,
        }), // 0
    ];
    assert_eq!(approx_messages_tokens(&msgs), 3);
}

#[test]
fn estimate_overhead_is_bytes_over_four() {
    assert_eq!(estimate_overhead("abcd", 8), 3);
    assert_eq!(estimate_overhead("", 0), 0);
}

#[test]
fn cjk_text_estimates_higher_than_legacy_bytes_over_four() {
    // 6 个中文字符：UTF-8 18 字节 → 旧口径 4；字符口径 6×1.25 = 7（保守方向）。
    let msg = AgentMessage::user_text("你好世界测试");
    assert_eq!(approx_message_tokens(&msg), 7);
    assert!(approx_message_tokens(&msg) > ("你好世界测试".len() / 4) as u32);
}

#[test]
fn mixed_cjk_ascii_text_uses_char_class_split() {
    // "ab"（ASCII 2/4=0）+ "中文"（2×1.25=2）→ 2。
    let msg = AgentMessage::user_text("ab中文");
    assert_eq!(approx_message_tokens(&msg), 2);
}

#[test]
fn tool_result_ascii_dense_uses_two_chars_per_token() {
    // ASCII 密集工具结果（JSON/代码/base64）：40 字符 → 保守口径 40/2 = 20，
    // 高于普通文本 4:1 的 10（对齐 openclaw TOOL_RESULT_CHARS_PER_TOKEN）。
    let text = "x".repeat(40);
    let msg = AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "t".into(),
        content: vec![ContentBlock::Text { text: text.clone() }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    });
    assert_eq!(approx_message_tokens(&msg), (text.chars().count() / 2) as u32);
    assert!(approx_message_tokens(&msg) > (text.len() / 4) as u32);
}

#[test]
fn tool_result_cjk_keeps_char_class_conservative() {
    // CJK 密集工具结果取 max 的另一侧：8 中文 ×1.25 = 10 > 8/2 = 4。
    let msg = AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "t".into(),
        content: vec![ContentBlock::Text { text: "你好世界测试连续".into() }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    });
    assert_eq!(approx_message_tokens(&msg), 10);
}

#[test]
fn image_estimate_tokens_takes_max_of_cap_and_byte_quarter() {
    // 短 data URL：视觉封顶主导。
    assert_eq!(image_estimate_tokens("data:image/png;base64,AAAA"), IMAGE_TOKEN_ESTIMATE);
    // 大 data URL（非视觉网关按文本计费 base64）：字节/4 主导（宁高估勿低估）。
    let big = format!("data:image/png;base64,{}", "A".repeat(200_000));
    assert_eq!(image_estimate_tokens(&big), (big.len() / 4) as u32);
    assert!(image_estimate_tokens(&big) > IMAGE_TOKEN_ESTIMATE);
}

#[test]
fn tool_result_image_counts_by_bytes_regression() {
    // 事故回归（2026-10-11）：ViewImage 大图结果按视觉封顶估算严重低估，
    // 网关按文本计费 base64 → 字节口径接管。
    let msg = AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "ViewImage".into(),
        content: vec![ContentBlock::Image {
            image_url: format!("data:image/png;base64,{}", "A".repeat(100_000)),
        }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    });
    // "data:image/png;base64," 22 字节 + 100_000 → /4 = 25_005。
    assert_eq!(approx_message_tokens(&msg), 25_005);
}

#[test]
fn errored_usage_is_not_a_pricing_concern_but_usage_is() {
    // 定价只看内容不看 stop_reason（Error/Aborted 锚点无效性属 estimate_context_tokens
    // 的职责，留在 ava-server）：本测试锚定「usage 不参与 approx 定价」。
    let mut a = AssistantMessage::text("m", "回答");
    a.usage = Usage { input_tokens: 999_999, output_tokens: 0, cache_read: 0, cache_write: 0 };
    assert_eq!(approx_message_tokens(&AgentMessage::Assistant(a)), 2);
}
