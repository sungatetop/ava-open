//! `types` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use base64::Engine as _;

/// 构造 `data:<mime>;base64,<payload>` data URL。
fn data_url(mime: &str, payload: &[u8]) -> String {
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(payload)
    )
}

#[test]
fn data_url_text_decodes_text_mime_only() {
    // text/* mime：解出 UTF-8 正文（组装层 text/plain 附件内联契约）。
    assert_eq!(
        data_url_text(&data_url("text/plain", "报告正文".as_bytes())).as_deref(),
        Some("报告正文")
    );
    assert_eq!(data_url_text(&data_url("text/markdown", b"# hi")).as_deref(), Some("# hi"));
    // 非 text/*：None（保留各适配器 PDF 等原生处理）。
    assert_eq!(data_url_text(&data_url("application/pdf", b"%PDF")), None);
    // 非 UTF-8 内容：None。
    assert_eq!(data_url_text(&data_url("text/plain", &[0xff, 0xfe])), None);
    // 非 data URL：None。
    assert_eq!(data_url_text("file:///tmp/a.txt"), None);
}

#[test]
fn user_input_text_roundtrips() {
    let u: UserInput = "hello".into();
    assert_eq!(u.text(), "hello");
    let blocks = u.into_blocks();
    assert_eq!(blocks.len(), 1);
    assert!(matches!(
        &blocks[0],
        InputContentBlock::Text { text } if text == "hello"
    ));
}

#[test]
fn user_input_blocks_keep_attachments() {
    let u = UserInput::Blocks(vec![
        InputContentBlock::Text { text: "看图".into() },
        InputContentBlock::Image {
            image_url: "data:image/png;base64,AAAA".into(),
        },
        InputContentBlock::File {
            name: "doc.pdf".into(),
            file_data: "data:application/pdf;base64,BBBB".into(),
        },
    ]);
    // text() 只取文本块，用于记忆召回/标题等文本用途。
    assert_eq!(u.text(), "看图");
    let blocks = u.into_blocks();
    assert_eq!(blocks.len(), 3);
    assert!(matches!(
        blocks[1],
        InputContentBlock::Image { .. }
    ));
    assert!(matches!(
        blocks[2],
        InputContentBlock::File { .. }
    ));
}

#[test]
fn sanitize_drops_malformed_tool_call_and_orphan_result() {
    // 会话中毒形态：空调用 + 空 id 结果 + 合法配对共存，仅畸形部分被剔除。
    let messages = vec![
        InputMessage {
            role: Role::Assistant,
            content: vec![
                InputContentBlock::Text {
                    text: "读取文件".into(),
                },
                InputContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "ReadFile".into(),
                    input: serde_json::json!({ "path": "a.ts" }),
                },
                InputContentBlock::ToolUse {
                    id: String::new(),
                    name: String::new(),
                    input: serde_json::Value::Null,
                },
            ],
        },
        InputMessage {
            role: Role::Tool,
            content: vec![
                InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: "c1".into(),
                    content: "ok".into(),
                    images: vec![],
                    is_error: false,
                }),
                InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: String::new(),
                    content: "unknown tool: ".into(),
                    images: vec![],
                    is_error: true,
                }),
            ],
        },
    ];
    let out = sanitize_for_request(&messages);
    assert_eq!(out.len(), 2);
    assert_eq!(
        out[0].content,
        vec![
            InputContentBlock::Text {
                text: "读取文件".into(),
            },
            InputContentBlock::ToolUse {
                id: "c1".into(),
                name: "ReadFile".into(),
                input: serde_json::json!({ "path": "a.ts" }),
            },
        ]
    );
    assert_eq!(
        out[1].content,
        vec![InputContentBlock::ToolResult(ToolResultContentBlock {
            tool_use_id: "c1".into(),
            content: "ok".into(),
            images: vec![],
            is_error: false,
        })]
    );
}

#[test]
fn sanitize_repairs_null_input_and_drops_empty_messages() {
    // input 非 object 修复为 {}（保住配对）；仅含畸形块的消息整体剔除。
    let messages = vec![
        InputMessage {
            role: Role::Assistant,
            content: vec![
                InputContentBlock::ToolUse {
                    id: "c2".into(),
                    name: "NoArg".into(),
                    input: serde_json::Value::Null,
                },
                InputContentBlock::ToolUse {
                    id: String::new(),
                    name: String::new(),
                    input: serde_json::Value::Null,
                },
            ],
        },
        InputMessage {
            role: Role::Tool,
            content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                tool_use_id: "c2".into(),
                content: "{}".into(),
                images: vec![],
                is_error: false,
            })],
        },
        InputMessage {
            role: Role::Assistant,
            content: vec![InputContentBlock::ToolUse {
                id: String::new(),
                name: String::new(),
                input: serde_json::Value::Null,
            }],
        },
    ];
    let out = sanitize_for_request(&messages);
    assert_eq!(
        out,
        vec![
            InputMessage {
                role: Role::Assistant,
                content: vec![InputContentBlock::ToolUse {
                    id: "c2".into(),
                    name: "NoArg".into(),
                    input: serde_json::json!({}),
                }],
            },
            InputMessage {
                role: Role::Tool,
                content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: "c2".into(),
                    content: "{}".into(),
                    images: vec![],
                    is_error: false,
                })],
            },
        ]
    );
}

#[test]
fn sanitize_synthesizes_results_for_unanswered_tool_uses() {
    // 中断恢复产物：c1 缺结果 → 紧随合成 error 结果；c2 有真实结果不受影响；
    // 被剔除的畸形 use（c3）不产生合成。
    let messages = vec![
        InputMessage {
            role: Role::Assistant,
            content: vec![
                InputContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "ReadFile".into(),
                    input: serde_json::json!({ "path": "a.ts" }),
                },
                InputContentBlock::ToolUse {
                    id: "c2".into(),
                    name: "ReadFile".into(),
                    input: serde_json::json!({ "path": "b.ts" }),
                },
                InputContentBlock::ToolUse {
                    id: "c3".into(),
                    name: String::new(),
                    input: serde_json::Value::Null,
                },
            ],
        },
        InputMessage {
            role: Role::Tool,
            content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                tool_use_id: "c2".into(),
                content: "ok".into(),
                images: vec![],
                is_error: false,
            })],
        },
    ];
    let out = sanitize_for_request(&messages);
    // 合成结果紧贴所在 assistant 消息（missing 按 use 序），真实结果保持原位。
    assert_eq!(
        out,
        vec![
            InputMessage {
                role: Role::Assistant,
                content: vec![
                    InputContentBlock::ToolUse {
                        id: "c1".into(),
                        name: "ReadFile".into(),
                        input: serde_json::json!({ "path": "a.ts" }),
                    },
                    InputContentBlock::ToolUse {
                        id: "c2".into(),
                        name: "ReadFile".into(),
                        input: serde_json::json!({ "path": "b.ts" }),
                    },
                ],
            },
            InputMessage {
                role: Role::Tool,
                content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: "c1".into(),
                    content: "Tool result was lost due to an interruption. Re-issue the tool call if still needed."
                        .into(),
                    images: vec![],
                    is_error: true,
                })],
            },
            InputMessage {
                role: Role::Tool,
                content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: "c2".into(),
                    content: "ok".into(),
                    images: vec![],
                    is_error: false,
                })],
            },
        ]
    );
}

#[test]
fn reasoning_effort_six_level_serde_roundtrip() {
    for (value, wire) in [
        (ReasoningEffort::Off, "off"),
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::Medium, "medium"),
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::Xhigh, "xhigh"),
        (ReasoningEffort::Max, "max"),
    ] {
        let json = serde_json::to_value(value).unwrap();
        assert_eq!(json, serde_json::json!(wire));
        let back: ReasoningEffort = serde_json::from_value(json).unwrap();
        assert_eq!(back, value);
    }
}

#[test]
fn thinking_format_serde_roundtrip() {
    for (value, wire) in [
        (ThinkingFormat::DeepSeek, "deepseek"),
        (ThinkingFormat::Qwen, "qwen"),
        (ThinkingFormat::QwenChatTemplate, "qwen_chat_template"),
        (ThinkingFormat::Unsupported, "unsupported"),
    ] {
        let json = serde_json::to_value(value).unwrap();
        assert_eq!(json, serde_json::json!(wire));
        let back: ThinkingFormat = serde_json::from_value(json).unwrap();
        assert_eq!(back, value);
    }
    // 缺省形态 DeepSeek（零回归）。
    assert_eq!(ThinkingFormat::default(), ThinkingFormat::DeepSeek);
}

#[test]
fn validate_thinking_fails_loud_on_unsupported_when_required() {
    let mut r = MessageRequest {
        thinking_format: Some(ThinkingFormat::Unsupported),
        thinking_required: true,
        reasoning_effort: Some(ReasoningEffort::Off),
        ..MessageRequest::default()
    };
    let err = r.validate_thinking().unwrap_err();
    assert!(err.contains("unsupported"), "报错应点明形态: {err}");

    // 非硬要求（内部调用方，如 AI 审核器）：静默放弃，不阻断请求。
    r.thinking_required = false;
    assert!(r.validate_thinking().is_ok());

    // 硬要求但没带任何思考设置：无需报错（用户没要求思考）。
    r.thinking_required = true;
    r.reasoning_effort = None;
    assert!(r.validate_thinking().is_ok());
}

#[test]
fn thinking_switch_prefers_effort_over_thinking_kind() {
    let mut r = MessageRequest::default();
    assert_eq!(r.thinking_switch(), None);

    r.thinking = Some(ThinkingConfig { kind: ThinkingKind::Enabled });
    assert_eq!(r.thinking_switch(), Some(true));
    r.thinking = Some(ThinkingConfig { kind: ThinkingKind::Disabled });
    assert_eq!(r.thinking_switch(), Some(false));

    // reasoning_effort 优先：Off 覆盖 thinking=Enabled；档位覆盖 thinking=Disabled。
    r.thinking = Some(ThinkingConfig { kind: ThinkingKind::Enabled });
    r.reasoning_effort = Some(ReasoningEffort::Off);
    assert_eq!(r.thinking_switch(), Some(false));
    r.thinking = Some(ThinkingConfig { kind: ThinkingKind::Disabled });
    r.reasoning_effort = Some(ReasoningEffort::High);
    assert_eq!(r.thinking_switch(), Some(true));
}
