//! `openai_compat` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::transport::STREAM_IDLE_TIMEOUT;
use crate::types::ReasoningEffort;

fn sample_request() -> MessageRequest {
    MessageRequest {
        model: "gpt-test".to_string(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("hi")],
        ..Default::default()
    }
}

#[test]
fn render_compat_body_sanitizes_poisoned_tool_history() {
    // 会话中毒形态：空 tool call + 空 id 结果落盘后，请求构建时剔除。
    let mut r = sample_request();
    r.messages = vec![
        InputMessage {
            role: Role::Assistant,
            content: vec![
                InputContentBlock::ToolUse {
                    id: "call_ok".into(),
                    name: "ReadFile".into(),
                    input: json!({ "path": "a.ts" }),
                },
                InputContentBlock::ToolUse {
                    id: String::new(),
                    name: String::new(),
                    input: json!(null),
                },
            ],
        },
        InputMessage {
            role: Role::Tool,
            content: vec![
                InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: "call_ok".into(),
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
    let body = render_compat_body(&r).unwrap();
    let msgs = body["messages"].as_array().unwrap();
    // 空调用与孤儿结果不进入请求；合法配对保留。
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["tool_calls"].as_array().map(Vec::len), Some(1));
    assert_eq!(msgs[0]["tool_calls"][0]["id"], "call_ok");
    assert_eq!(msgs[1]["tool_call_id"], "call_ok");
}

#[test]
fn render_compat_body_sampling_omitted_when_unset() {
    // 未配置采样参数：字段整体省略，由网关取模型默认（发 0 会被部分模型拒绝）。
    let r = sample_request();
    let body = render_compat_body(&r).unwrap();
    assert!(body.get("temperature").is_none());
    assert!(body.get("top_p").is_none());
    assert!(body.get("top_k").is_none());
}

#[test]
fn render_compat_body_sampling_renders_configured_values() {
    // 模型级采样配置必须落到线协议（Kimi 3.1 要求 temperature=1 才能通过）。
    let mut r = sample_request();
    r.temperature = Some(1.0);
    r.top_p = Some(0.9);
    // top_k 不在 OpenAI 兼容线协议内，即便配置也不下发（避免严格网关 400）。
    r.top_k = Some(40);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["temperature"].as_f64(), Some(1.0));
    // f32 → JSON 数值经 f64 提升（0.9f32 的精确值是 0.899999976…），按位比较不适用。
    assert_eq!(body["top_p"].as_f64(), Some(f64::from(0.9f32)));
    assert!(body.get("top_k").is_none());
}

#[test]
fn render_compat_body_response_format_json_schema() {
    let mut r = sample_request();
    r.response_format = Some(ResponseFormat::JsonSchema {
        schema: json!({ "type": "object" }),
    });
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(
        body["response_format"]["json_schema"]["schema"],
        json!({ "type": "object" })
    );
    assert_eq!(body["response_format"]["json_schema"]["strict"], true);
}

#[test]
fn render_compat_body_response_format_json_object() {
    let mut r = sample_request();
    r.response_format = Some(ResponseFormat::JsonObject);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["response_format"]["type"], "json_object");
}

#[test]
fn render_body_stream_options_follows_stream_usage_flag() {
    // 流式 + 默认 stream_usage=true → 携带 include_usage（usage 末端帧）。
    let mut r = sample_request();
    r.stream = true;
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["stream_options"]["include_usage"], true);

    // 显式关闭 → 不携带（部分网关不识别 stream_options 会 4xx）。
    let mut r = sample_request();
    r.stream = true;
    r.stream_usage = false;
    let body = render_compat_body(&r).unwrap();
    assert!(body.get("stream_options").is_none());

    // 非流式请求 → 恒不携带。
    let body = render_compat_body(&sample_request()).unwrap();
    assert!(body.get("stream_options").is_none());
}

#[test]
fn render_messages_file_attachment_never_emits_file_part() {
    // chat completions 协议无 file content part（严格服务器 400 拒绝，历史缺陷
    // 「上传 word 文档提示不支持」）：文本类附件内联为 text part；file:// 引用
    // 渲染为路径注记；二进制 data URL 降级文本注记。任何形态都不再产生
    // `{"type":"file"}`。
    use base64::Engine as _;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let msg = InputMessage {
        role: Role::User,
        content: vec![
            InputContentBlock::Text { text: "审查这份报告".into() },
            InputContentBlock::File {
                name: "S4-1.docx".into(),
                file_data: format!("data:text/plain;base64,{}", b64("报告正文".as_bytes())),
            },
            InputContentBlock::File {
                name: "notes.txt".into(),
                file_data: r"file://C:\cache\ava\uploads\att-x-notes.txt".into(),
            },
            InputContentBlock::File {
                name: "legacy.doc".into(),
                file_data: format!("data:application/octet-stream;base64,{}", b64(b"\xd0\xcf")),
            },
        ],
    };
    let out = render_messages(&[msg], None);
    assert_eq!(
        out[0]["content"],
        json!([
            { "type": "text", "text": "审查这份报告" },
            { "type": "text", "text": "<file name=\"S4-1.docx\">\n报告正文\n</file>" },
            {
                "type": "text",
                "text": "[附件 notes.txt]：C:\\cache\\ava\\uploads\\att-x-notes.txt",
            },
            {
                "type": "text",
                "text": "[附件 legacy.doc]：二进制附件，无可用路径",
            },
        ])
    );
    let body_text = serde_json::to_string(&out).unwrap();
    assert!(!body_text.contains("\"type\":\"file\""), "不得出现 file part: {body_text}");
}

fn sse_stream(frames: &[&str]) -> std::pin::Pin<Box<OpenAiSseStream>> {
    let bytes: Vec<std::result::Result<bytes::Bytes, reqwest::Error>> = frames
        .iter()
        .map(|f| Ok(bytes::Bytes::from(f.to_string())))
        .collect();
    Box::pin(OpenAiSseStream {
        bytes: IdleTimeoutStream::new(
            futures_util::stream::iter(bytes),
            crate::transport::FIRST_BYTE_TIMEOUT_MIN,
            STREAM_IDLE_TIMEOUT,
        ),
        parser: SseParser::new(),
        buffer: std::collections::VecDeque::new(),
        done: false,
        tool_calls: std::collections::BTreeMap::new(),
        text: String::new(),
    })
}

/// 回归测试：工具调用轮的收尾 usage chunk 在 finish_reason 之后、[DONE] 之前到达
/// （vLLM/中转实测序列）。MessageStop 只能由 [DONE] 触发一次，usage delta 必须先于
/// MessageStop 入队，否则 adapter 在第一个 MessageStop 即 finalize 导致工具轮用量全 0。
#[tokio::test]
async fn translate_tool_calls_keeps_trailing_usage_before_message_stop() {
    let mut stream = sse_stream(&[
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"search\",\"arguments\":\"{}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":7,\"prompt_tokens_details\":{\"cached_tokens\":20}}}\n\n",
        "data: [DONE]\n\n",
    ]);
    let mut events = Vec::new();
    while let Some(ev) = stream.next().await {
        events.push(ev.expect("流式翻译不应失败"));
    }
    assert_eq!(events.len(), 4);
    assert!(matches!(&events[0], StreamEvent::ContentBlockStart { .. }));
    assert!(
        matches!(&events[1],
            StreamEvent::MessageDelta { usage: None, stop_reason: Some(s) }
            if s == "tool_calls")
    );
    assert!(
        matches!(&events[2],
            StreamEvent::MessageDelta { usage: Some(u), stop_reason: None }
            if u.input_tokens == 100 && u.output_tokens == 7 && u.cache_read == 20)
    );
    assert!(matches!(events[3], StreamEvent::MessageStop));
}

// —— reasoning_efforts 声明查表渲染（对齐 dsh dispatch / OpenRouter 归一层）。

#[test]
fn render_body_maps_declared_effort_to_wire_spelling() {
    let mut r = sample_request();
    r.reasoning_effort = Some(ReasoningEffort::Xhigh);
    r.reasoning_efforts = Some(
        [
            (ReasoningEffort::Low, "low"),
            (ReasoningEffort::Medium, "medium"),
            (ReasoningEffort::Xhigh, "xhigh"),
        ]
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect(),
    );
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["reasoning_effort"], "xhigh");

    // off 特判：声明存在时 Off 仍走关思考，不下发 reasoning_effort。
    r.reasoning_effort = Some(ReasoningEffort::Off);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["thinking"]["type"], "disabled");
    assert!(body.get("reasoning_effort").is_none());
}

#[test]
fn render_body_fails_loud_when_declared_effort_not_covered() {
    let mut r = sample_request();
    r.reasoning_effort = Some(ReasoningEffort::High);
    r.reasoning_efforts = Some(
        [(ReasoningEffort::Low, "low"), (ReasoningEffort::Xhigh, "xhigh")]
            .into_iter()
            .map(|(k, v)| (k, v.to_string()))
            .collect(),
    );
    let err = render_compat_body(&r).unwrap_err().to_string();
    assert!(err.contains("high"), "fail-loud 信息应含未声明档位: {err}");
}

#[test]
fn render_body_falls_back_to_enum_name_without_declaration() {
    let mut r = sample_request();
    r.reasoning_effort = Some(ReasoningEffort::High);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["reasoning_effort"], "high");
}

// —— thinking_format per-route 渲染分派（ADR-001）。

#[test]
fn render_body_dispatches_thinking_format_to_wire_shape() {
    // 关闭思考：各形态只写自己的字段，不得混入其他形态的键。
    let mut r = sample_request();
    r.thinking_format = Some(ThinkingFormat::DeepSeek);
    r.reasoning_effort = Some(ReasoningEffort::Off);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["thinking"]["type"], "disabled");
    assert!(body.get("enable_thinking").is_none());
    assert!(body.get("chat_template_kwargs").is_none());
    assert!(body.get("reasoning_effort").is_none());

    let mut r = sample_request();
    r.thinking_format = Some(ThinkingFormat::Qwen);
    r.reasoning_effort = Some(ReasoningEffort::Off);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["enable_thinking"], false);
    assert!(body.get("thinking").is_none());
    assert!(body.get("chat_template_kwargs").is_none());
    assert!(body.get("reasoning_effort").is_none());

    let mut r = sample_request();
    r.thinking_format = Some(ThinkingFormat::QwenChatTemplate);
    r.reasoning_effort = Some(ReasoningEffort::Off);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
    assert!(body.get("thinking").is_none());
    assert!(body.get("enable_thinking").is_none());
    assert!(body.get("reasoning_effort").is_none());
}

#[test]
fn render_body_thinking_format_enabled_side() {
    // 开启思考同样按形态分派（thinking.kind=Enabled 与 effort 档位两条来源）。
    let mut r = sample_request();
    r.thinking_format = Some(ThinkingFormat::QwenChatTemplate);
    r.thinking = Some(crate::types::ThinkingConfig { kind: crate::types::ThinkingKind::Enabled });
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);

    r.thinking = None;
    r.reasoning_effort = Some(ReasoningEffort::High);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
    assert_eq!(body["reasoning_effort"], "high");
}

#[test]
fn render_body_unsupported_format_emits_no_thinking_field() {
    // Unsupported：任何思考设置都不下发字段；非硬要求（默认 thinking_required=false）不报错。
    let mut r = sample_request();
    r.thinking_format = Some(ThinkingFormat::Unsupported);
    r.reasoning_effort = Some(ReasoningEffort::Off);
    let body = render_compat_body(&r).unwrap();
    assert!(body.get("thinking").is_none());
    assert!(body.get("enable_thinking").is_none());
    assert!(body.get("chat_template_kwargs").is_none());
}

#[test]
fn render_body_none_format_keeps_deepseek_shape() {
    // 缺省（None）等价 DeepSeek：回归保护，既有路由行为不变。
    let mut r = sample_request();
    r.thinking = Some(crate::types::ThinkingConfig { kind: crate::types::ThinkingKind::Disabled });
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["thinking"]["type"], "disabled");
}

#[test]
fn render_body_omits_max_tokens_when_unconfigured() {
    // 事故回归（2026-10-11）：max_tokens=0 下发字段被网关解读为「请求 0 输出
    // token」直接 400；未配置时省略字段，由供应商取默认。
    let mut r = sample_request();
    r.max_tokens = 0;
    let body = render_compat_body(&r).unwrap();
    assert!(body.get("max_tokens").is_none());
    // 已配置时正常下发。
    let body = render_compat_body(&sample_request()).unwrap();
    assert_eq!(body["max_tokens"], 128);
}

// —— E3 归因头：压缩影子请求附带 `x-ava-compact: 1`（对齐 dsh `x-deepseek-harness-compact`）。

#[test]
fn build_request_attaches_compaction_attribution_header() {
    let client = OpenAiClient::new(OpenAiConfig::new("http://localhost:9/v1", None));

    // 压缩影子请求（request.compaction=true）→ 附带归因头。
    let req = client.build_request(true).body("{}").build().unwrap();
    assert_eq!(
        req.headers().get("x-ava-compact").map(|v| v.to_str().unwrap()),
        Some("1")
    );

    // 普通请求 → 无此头。
    let req = client.build_request(false).body("{}").build().unwrap();
    assert!(req.headers().get("x-ava-compact").is_none());
}

// —— ADR-002：思考开关形态探测的响应信号解析与探测请求体构造。

#[test]
fn parse_thinking_signal_detects_thinking_by_reasoning_tokens() {
    // 实测基线形态（local vLLM / Qwen3.8-27B）：reasoning_tokens=29 且 message.reasoning 非空。
    let v = json!({
        "choices": [{ "message": { "role": "assistant", "content": "391", "reasoning": "17*23=391" } }],
        "usage": { "completion_tokens_details": { "reasoning_tokens": 29 } }
    });
    assert_eq!(parse_thinking_signal(&v), Some(ThinkingSignal::Thinking));
    // 仅 reasoning_tokens > 0（网关不回 message.reasoning）也判思考。
    let v = json!({
        "choices": [{ "message": { "content": "391" } }],
        "usage": { "completion_tokens_details": { "reasoning_tokens": 5 } }
    });
    assert_eq!(parse_thinking_signal(&v), Some(ThinkingSignal::Thinking));
    // 仅 message.reasoning_content 非空（DeepSeek 官方字段名）也判思考。
    let v = json!({
        "choices": [{ "message": { "content": "391", "reasoning_content": "ok" } }],
    });
    assert_eq!(parse_thinking_signal(&v), Some(ThinkingSignal::Thinking));
}

#[test]
fn parse_thinking_signal_detects_idle_when_thinking_off() {
    // 实测 QwenChatTemplate 关思考生效：reasoning_tokens=0 且 reasoning 字段缺失。
    let v = json!({
        "choices": [{ "message": { "role": "assistant", "content": "391" } }],
        "usage": { "completion_tokens_details": { "reasoning_tokens": 0 } }
    });
    assert_eq!(parse_thinking_signal(&v), Some(ThinkingSignal::Idle));
    // 字段完全缺失（部分网关不返回 usage 明细）也判未思考。
    let v = json!({ "choices": [{ "message": { "content": "391" } }] });
    assert_eq!(parse_thinking_signal(&v), Some(ThinkingSignal::Idle));
    // 只有空白 reasoning 不算思考。
    let v = json!({
        "choices": [{ "message": { "content": "391", "reasoning": "  " } }],
        "usage": { "completion_tokens_details": { "reasoning_tokens": 0 } }
    });
    assert_eq!(parse_thinking_signal(&v), Some(ThinkingSignal::Idle));
}

#[test]
fn parse_thinking_signal_is_none_for_unrecognized_payload() {
    // 非 chat completion 响应（无 choices 无 usage）：不可判定，探测不写库。
    assert_eq!(parse_thinking_signal(&json!({ "error": { "message": "x" } })), None);
    assert_eq!(parse_thinking_signal(&json!({})), None);
}

#[test]
fn thinking_probe_body_baseline_omits_switch_and_candidates_emit_single_field() {
    // 基线：不下发任何思考开关字段（观察默认是否思考）。
    let baseline = thinking_probe_body("m", None, None);
    assert!(baseline.get("thinking").is_none());
    assert!(baseline.get("enable_thinking").is_none());
    assert!(baseline.get("chat_template_kwargs").is_none());
    assert_eq!(baseline["max_tokens"], json!(THINKING_PROBE_MAX_TOKENS));
    assert_eq!(baseline["stream"], false);
    // 候选形态：各自只下发自己的关思考字段（ADR-001 单形态约束）。
    let ds = thinking_probe_body("m", None, Some(ThinkingFormat::DeepSeek));
    assert_eq!(ds["thinking"], json!({ "type": "disabled" }));
    assert!(ds.get("enable_thinking").is_none());
    assert!(ds.get("chat_template_kwargs").is_none());
    let qw = thinking_probe_body("m", None, Some(ThinkingFormat::Qwen));
    assert_eq!(qw["enable_thinking"], false);
    assert!(qw.get("thinking").is_none());
    let ct = thinking_probe_body("m", None, Some(ThinkingFormat::QwenChatTemplate));
    assert_eq!(ct["chat_template_kwargs"], json!({ "enable_thinking": false }));
    assert!(ct.get("thinking").is_none());
    assert!(ct.get("enable_thinking").is_none());
}

#[test]
fn thinking_probe_body_applies_sampling_params() {
    let sampling = crate::capabilities::SamplingParams {
        temperature: Some(0.75),
        top_p: Some(0.5),
        top_k: None,
    };
    let body = thinking_probe_body("m", Some(&sampling), None);
    assert_eq!(body["temperature"], json!(0.75));
    assert_eq!(body["top_p"], json!(0.5));
    assert!(body.get("top_k").is_none());
}
