//! `dashscope` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::transport::STREAM_IDLE_TIMEOUT;
use crate::types::{ReasoningEffort, ThinkingConfig};

fn sample_request() -> MessageRequest {
    MessageRequest {
        model: "qwen-plus".to_string(),
        max_tokens: 1024,
        system: Some("你是助手".to_string()),
        messages: vec![InputMessage::user_text("你好")],
        temperature: Some(0.3),
        thinking: Some(ThinkingConfig { kind: ThinkingKind::Enabled }),
        ..Default::default()
    }
}

#[test]
fn render_compat_body_maps_openai_fields() {
    let body = render_compat_body(&sample_request()).unwrap();
    assert_eq!(body["model"], "qwen-plus");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][0]["content"], "你是助手");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(body["messages"][1]["content"], "你好");
    assert_eq!(body["max_tokens"], 1024);
    assert_eq!(body["stream"], false);
    assert_eq!(body["enable_thinking"], true);
    assert!((body["temperature"].as_f64().unwrap() - 0.3).abs() < 1e-6);
    // 非流式不带 stream_options。
    assert!(body.get("stream_options").is_none());
}

#[test]
fn render_compat_body_stream_options_follows_stream_usage_flag() {
    // 流式 + 默认 stream_usage=true → 携带 include_usage（usage 末端帧）。
    let mut r = sample_request();
    r.stream = true;
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);

    // 显式关闭 → 不携带（部分网关不识别 stream_options 会 4xx），与
    // openai_compat 同契约（per-route 开关，对齐 dsh streamOptions.includeUsage）。
    let mut r = sample_request();
    r.stream = true;
    r.stream_usage = false;
    let body = render_compat_body(&r).unwrap();
    assert!(body.get("stream_options").is_none());
}

#[test]
fn render_compat_body_reasoning_effort_forces_enable_thinking() {
    let mut r = sample_request();
    r.thinking = None;
    r.reasoning_effort = Some(ReasoningEffort::High);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["enable_thinking"], true);
    assert!(body.get("reasoning_effort").is_none());
}

#[test]
fn render_compat_body_reasoning_effort_off_disables_thinking() {
    let mut r = sample_request();
    r.reasoning_effort = Some(ReasoningEffort::Off);
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["enable_thinking"], false);
}

#[test]
fn validate_thinking_rejects_disabled_with_effort() {
    let mut r = sample_request();
    r.thinking = Some(ThinkingConfig { kind: ThinkingKind::Disabled });
    r.reasoning_effort = Some(ReasoningEffort::High);
    assert!(r.validate_thinking().is_err());
    r.reasoning_effort = Some(ReasoningEffort::Off);
    assert!(r.validate_thinking().is_ok());
    r.reasoning_effort = None;
    assert!(r.validate_thinking().is_ok());
}

#[test]
fn render_compat_body_thinking_disabled_disables() {
    let mut r = sample_request();
    r.thinking = Some(ThinkingConfig { kind: ThinkingKind::Disabled });
    r.reasoning_effort = None;
    let body = render_compat_body(&r).unwrap();
    assert_eq!(body["enable_thinking"], false);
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
fn render_compat_body_omits_max_tokens_when_unconfigured() {
    // max_tokens=0 → 字段省略（网关会解读为「请求 0 输出 token」），>0 正常下发。
    let mut r = sample_request();
    r.max_tokens = 0;
    let body = render_compat_body(&r).unwrap();
    assert!(body.get("max_tokens").is_none());
    let body = render_compat_body(&sample_request()).unwrap();
    assert_eq!(body["max_tokens"], 1024);
}

#[test]
fn render_compat_messages_converts_multimodal_parts() {
    let msg = InputMessage {
        role: Role::User,
        content: vec![
            InputContentBlock::Text { text: "看图看视频看文档".into() },
            InputContentBlock::Image {
                image_url: "https://example.com/a.png".into(),
            },
            InputContentBlock::Video {
                video_url: "https://example.com/b.mp4".into(),
            },
            InputContentBlock::File {
                name: "doc.pdf".into(),
                file_data: "data:application/pdf;base64,AAAA".into(),
            },
        ],
    };
    let out = render_compat_messages(&[msg], None);
    assert_eq!(
        out[0]["content"],
        json!([
            { "type": "text", "text": "看图看视频看文档" },
            { "type": "image_url", "image_url": { "url": "https://example.com/a.png" } },
            { "type": "video_url", "video_url": "https://example.com/b.mp4" },
            { "type": "file", "file_url": "data:application/pdf;base64,AAAA" },
        ])
    );
}

#[test]
fn render_compat_messages_text_file_inline_as_text_part() {
    // 文本类附件（组装层已提取为 text/plain）内联为 text part；PDF 保持 file part。
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode("正文内容".as_bytes());
    let msg = InputMessage {
        role: Role::User,
        content: vec![
            InputContentBlock::File {
                name: "S4-1.docx".into(),
                file_data: format!("data:text/plain;base64,{b64}"),
            },
            InputContentBlock::File {
                name: "doc.pdf".into(),
                file_data: "data:application/pdf;base64,AAAA".into(),
            },
        ],
    };
    let out = render_compat_messages(&[msg], None);
    assert_eq!(
        out[0]["content"],
        json!([
            { "type": "text", "text": "<file name=\"S4-1.docx\">\n正文内容\n</file>" },
            { "type": "file", "file_url": "data:application/pdf;base64,AAAA" },
        ])
    );
}

#[test]
fn render_compat_messages_tool_calls_and_tool_results() {
    let assistant = InputMessage {
        role: Role::Assistant,
        content: vec![
            InputContentBlock::Thinking { thinking: "内部思考".into() },
            InputContentBlock::ToolUse {
                id: "call_1".into(),
                name: "search".into(),
                input: json!({ "q": "x" }),
            },
        ],
    };
    let tool_msg = InputMessage {
        role: Role::Tool,
        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
            tool_use_id: "call_1".into(),
            content: "搜索结果".into(),
            images: vec!["data:image/png;base64,AAAA".into()],
            is_error: false,
        })],
    };
    let out = render_compat_messages(&[assistant, tool_msg], None);
    // assistant：Thinking 跳过（不发 reasoning_content）；ToolUse → 顶层 tool_calls，content 置空。
    assert_eq!(out[0]["role"], "assistant");
    assert_eq!(
        out[0]["tool_calls"],
        json!([{
            "id": "call_1",
            "type": "function",
            "function": { "name": "search", "arguments": "{\"q\":\"x\"}" }
        }])
    );
    assert_eq!(out[0]["content"], "");
    assert!(out[0].get("reasoning_content").is_none());
    // tool：content 为字符串，附带图片降级为文本注记。
    assert_eq!(out[1]["role"], "tool");
    assert_eq!(out[1]["tool_call_id"], "call_1");
    assert_eq!(out[1]["content"], "搜索结果\n[图片已省略: 1 张]");
}

#[test]
fn compat_render_sanitizes_poisoned_tool_history() {
    // 会话中毒形态：空 tool call + 空 id 结果落盘后，请求构建时剔除，会话恢复可用。
    let assistant = InputMessage {
        role: Role::Assistant,
        content: vec![
            InputContentBlock::Text {
                text: "读取文件".into(),
            },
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
    };
    let tool_msg = InputMessage {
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
    };
    let out = render_compat_messages(&[assistant, tool_msg], None);
    // 空调用与孤儿结果不进入请求；合法配对保留。
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["tool_calls"].as_array().map(Vec::len), Some(1));
    assert_eq!(out[0]["tool_calls"][0]["id"], "call_ok");
    assert_eq!(out[1]["tool_call_id"], "call_ok");
}

#[test]
fn chat_url_normalizes_base_url_variants() {
    let expected = "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions";
    for base in [
        "https://dashscope.aliyuncs.com",
        "https://dashscope.aliyuncs.com/",
        "https://dashscope.aliyuncs.com/api/v1",
        "https://dashscope.aliyuncs.com/api/v1/",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "https://dashscope.aliyuncs.com/compatible-mode",
    ] {
        let client = DashScopeChatClient::new(base, None);
        assert_eq!(client.chat_url(), expected, "base_url 形态 {base} 规范化失败");
    }
}

#[test]
fn parse_compat_response_parses_text_reasoning_tool_usage() {
    let body = r#"{
        "id": "chatcmpl-req-1",
        "model": "qwen-plus",
        "choices": [{
            "index": 0,
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "reasoning_content": "先想想",
                "content": "我查一下",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "search", "arguments": "{\"q\":\"x\"}" }
                }]
            }
        }],
        "usage": {
            "prompt_tokens": 57,
            "completion_tokens": 27,
            "prompt_tokens_details": { "cached_tokens": 7 }
        }
    }"#;
    let resp = parse_compat_response("qwen-plus", body).unwrap();
    assert_eq!(resp.text(), "我查一下");
    let thinking = resp
        .content
        .iter()
        .find_map(|b| match b {
            ContentBlock::Thinking { thinking } => Some(thinking.as_str()),
            _ => None,
        });
    assert_eq!(thinking, Some("先想想"));
    let calls = resp.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "search");
    assert_eq!(calls[0].arguments, json!({ "q": "x" }));
    // prompt_tokens 含缓存部分：input = 57 - 7。
    assert_eq!(resp.usage.input_tokens, 50);
    assert_eq!(resp.usage.cache_read, 7);
    assert_eq!(resp.usage.output_tokens, 27);
    assert_eq!(resp.stop_reason.as_deref(), Some("tool_calls"));
    assert_eq!(resp.request_id.as_deref(), Some("chatcmpl-req-1"));
}

#[test]
fn parse_compat_response_maps_length_finish_reason() {
    let body = r#"{
        "choices": [{ "finish_reason": "length", "message": { "content": "截断" } }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
    }"#;
    let resp = parse_compat_response("qwen-plus", body).unwrap();
    assert_eq!(resp.stop_reason.as_deref(), Some("max_tokens"));
    assert_eq!(resp.usage.input_tokens, 10);
    assert_eq!(resp.usage.output_tokens, 5);
}

#[test]
fn parse_compat_error_reads_nested_and_flat_bodies() {
    // OpenAI 嵌套 error 风格。
    let err = parse_compat_error(
        400,
        r#"{"error":{"code":"InvalidParameter","message":"url error","request_id":"r-1"}}"#,
    );
    match &err {
        ApiError::Provider { status, message, .. } => {
            assert_eq!(*status, 400);
            assert_eq!(message, "url error");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    // DashScope 原生平铺 {code,message} 风格。
    let err = parse_compat_error(
        400,
        r#"{"code":"InvalidParameter","message":"模型不存在","request_id":"r-9"}"#,
    );
    match err {
        ApiError::Provider { status, message, .. } => {
            assert_eq!(status, 400);
            assert_eq!(message, "模型不存在");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    // 非 JSON 兜底：message 用占位，body 原样保留。
    let err = parse_compat_error(500, "Internal Server Error");
    match err {
        ApiError::Provider { status, message, body } => {
            assert_eq!(status, 500);
            assert_eq!(message, "unknown error");
            assert_eq!(body, "Internal Server Error");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

/// 从 SSE 文本帧构造流（绕过 HTTP，直接测 translate / poll_next）。
fn sse_stream(frames: &[&str]) -> std::pin::Pin<Box<DashScopeSseStream>> {
    let bytes: Vec<std::result::Result<bytes::Bytes, reqwest::Error>> = frames
        .iter()
        .map(|f| Ok(bytes::Bytes::from(f.to_string())))
        .collect();
    Box::pin(DashScopeSseStream {
        bytes: IdleTimeoutStream::new(
            futures_util::stream::iter(bytes),
            crate::transport::FIRST_BYTE_TIMEOUT_MIN,
            STREAM_IDLE_TIMEOUT,
        ),
        parser: SseParser::new(),
        buffer: std::collections::VecDeque::new(),
        done: false,
        tool_calls: std::collections::BTreeMap::new(),
        error: None,
    })
}

#[tokio::test]
async fn translate_parses_delta_usage_and_done_events() {
    let mut stream = sse_stream(&[
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"思考\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"回答\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    ]);
    let mut events = Vec::new();
    while let Some(ev) = stream.next().await {
        events.push(ev.expect("流式翻译不应失败"));
    }
    assert_eq!(events.len(), 5);
    assert!(
        matches!(&events[0],
            StreamEvent::ContentBlockDelta { index: 0, delta: ContentBlockDelta::ThinkingDelta { thinking } }
            if thinking == "思考")
    );
    assert!(
        matches!(&events[1],
            StreamEvent::ContentBlockDelta { index: 0, delta: ContentBlockDelta::TextDelta { text } }
            if text == "回答")
    );
    assert!(
        matches!(&events[2],
            StreamEvent::MessageDelta { usage: None, stop_reason: Some(s) }
            if s == "max_tokens")
    );
    assert!(
        matches!(&events[3],
            StreamEvent::MessageDelta { usage: Some(u), stop_reason: None }
            if u.input_tokens == 10 && u.output_tokens == 5)
    );
    assert!(matches!(events[4], StreamEvent::MessageStop));
}

#[tokio::test]
async fn translate_accumulates_tool_calls_until_finish() {
    let mut stream = sse_stream(&[
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"search\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"x\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    ]);
    let mut events = Vec::new();
    while let Some(ev) = stream.next().await {
        events.push(ev.expect("流式翻译不应失败"));
    }
    // MessageStop 仅由 [DONE] 触发一次（结束分支不提前发，保证收尾 usage 先于终止入队）。
    assert_eq!(events.len(), 3);
    match &events[0] {
        StreamEvent::ContentBlockStart {
            index: 0,
            block: ContentBlock::ToolUse { id, name, input },
        } => {
            assert_eq!(id, "call_1");
            assert_eq!(name, "search");
            assert_eq!(input, &json!({ "q": "x" }));
        }
        other => panic!("期望 ToolUse 块，实际 {other:?}"),
    }
    assert!(
        matches!(&events[1],
            StreamEvent::MessageDelta { usage: None, stop_reason: Some(s) }
            if s == "tool_calls")
    );
    assert!(matches!(events[2], StreamEvent::MessageStop));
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

/// 流式错误帧 → poll_next 优先返回 Err（修复静默吞错），随后流结束。
#[tokio::test]
async fn stream_error_frame_surfaces_error_instead_of_silent_success() {
    let mut stream = sse_stream(&[
        "data: {\"choices\":[{\"delta\":{\"content\":\"部分\"}}]}\n\n",
        "data: {\"error\":{\"code\":\"InvalidParameter\",\"message\":\"url error\"}}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"不应收到\"}}]}\n\n",
        "data: [DONE]\n\n",
    ]);
    // 错误帧之前已到达的文本增量正常流出（逐帧 chunk 推进）。
    match stream.next().await {
        Some(Ok(StreamEvent::ContentBlockDelta {
            delta: ContentBlockDelta::TextDelta { text },
            ..
        })) => {
            assert_eq!(text, "部分");
        }
        other => panic!("期望文本增量，实际 {other:?}"),
    }
    // 错误帧 → Err 上抛，而非静默成功。
    match stream.next().await {
        Some(Err(ApiError::Provider { status, message, .. })) => {
            assert_eq!(status, 200);
            assert_eq!(message, "url error");
        }
        other => panic!("期望错误上抛，实际 {other:?}"),
    }
    // 错误后流结束（不吐残留事件、不再 MessageStop）。
    assert!(stream.next().await.is_none());
}

/// 真实 API 冒烟（默认忽略）：验证兼容端点非流式 + 流式转换链路。
/// 运行：`$env:DASHSCOPE_API_KEY="sk-..." ; cargo test -p ava-providers
/// real_compat_chat_smoke -- --ignored --nocapture`
#[tokio::test]
#[ignore = "真实 API 冒烟：需 DASHSCOPE_API_KEY 环境变量"]
async fn real_compat_chat_smoke() {
    let Ok(key) = std::env::var("DASHSCOPE_API_KEY") else {
        println!("[compat smoke] 未设置 DASHSCOPE_API_KEY，跳过");
        return;
    };
    // 裸域名形态 base_url：顺带验证 chat_url 规范化。
    let client = DashScopeChatClient::new("https://dashscope.aliyuncs.com", Some(key));

    let req = MessageRequest {
        model: "qwen-plus".to_string(),
        messages: vec![InputMessage::user_text("用一句话介绍你自己")],
        thinking: Some(ThinkingConfig { kind: ThinkingKind::Enabled }),
        ..Default::default()
    };

    // 非流式。
    let resp = client.send(&req, /*on_retry*/ None).await.expect("兼容 send 失败");
    println!("[compat send] {}", resp.text());
    assert!(!resp.text().is_empty());

    // 流式：断言收到思考/文本增量与 MessageStop。
    let mut stream = client
        .stream(&req.with_streaming(), /*on_retry*/ None)
        .await
        .expect("兼容 stream 失败");
    let mut full = String::new();
    let mut think_text = String::new();
    let mut saw_stop = false;
    while let Some(ev) = stream.next().await {
        let ev = match ev {
            Ok(e) => e,
            Err(e) => {
                println!("[compat stream] ERR {e:?}");
                break;
            }
        };
        println!("[compat stream] {ev:?}");
        match ev {
            StreamEvent::ContentBlockDelta {
                delta: ContentBlockDelta::TextDelta { text },
                ..
            } => full.push_str(&text),
            StreamEvent::ContentBlockDelta {
                delta: ContentBlockDelta::ThinkingDelta { thinking },
                ..
            } => think_text.push_str(&thinking),
            StreamEvent::MessageStop => {
                saw_stop = true;
                break;
            }
            _ => {}
        }
    }
    println!("[compat stream] full={full:?} thinking_len={}", think_text.len());
    assert!(!full.is_empty(), "流式应收到文本增量");
    assert!(saw_stop, "流式应收到 MessageStop");
}

// ---- 与协议无关的既有测试（模型同步 / build_entry） --------------------

use crate::capabilities::ModelKind;

#[test]
fn native_base_kept_when_already_native() {
    let s = DashScopeSource::new(
        "aliyun".into(),
        "k".into(),
        DASHSCOPE_NATIVE.into(),
    );
    assert_eq!(s.base_url, DASHSCOPE_NATIVE);
}

#[test]
fn compatible_mode_config_redirects_to_native() {
    let s = DashScopeSource::new(
        "aliyun".into(),
        "k".into(),
        "https://dashscope.aliyuncs.com/compatible-mode/v1".into(),
    );
    assert_eq!(s.base_url, DASHSCOPE_NATIVE);
}

#[test]
fn build_entry_uses_config_id() {
    let entry = json!({ "model": "qwen-image-3.0", "name": "Qwen-Image-3.0", "capabilities": ["IG"] });
    let e = build_entry(
        "aliyun",
        "qwen-image-3.0",
        "Qwen-Image-3.0",
        ModelKind::ImageGeneration,
        &entry,
        None,
    );
    assert_eq!(e.id, "aliyun:qwen-image-3.0");
}

#[test]
fn build_entry_carries_v2_dashscope_fields() {
    // 验证 V2 新字段（tags/features/vendor_tag/inference_provider/published_at/reasoning）
    // 从 DashScope 原生响应正确抽取。
    let entry = json!({
        "model": "qwen3.8-max",
        "name": "Qwen3.8-Max",
        "description": "旗舰对话模型",
        "features": ["function-calling", "structured-outputs", "cache"],
        "capabilities": ["TG", "VU", "Reasoning"],
        "provider": "qwen",
        "inference_provider": "aliyun-bailian",
        "published_time": "2026-08-01 12:00:00",
        "model_info": {
            "context_window": 1000000,
            "max_input_tokens": 991808,
            "max_output_tokens": 131072,
            "max_reasoning_tokens": 262144,
            "reasoning_max_input_tokens": 983616,
            "reasoning_max_output_tokens": 131072
        },
        "inference_metadata": {
            "request_modality": ["Text", "Image", "Video"],
            "response_modality": ["Text"]
        }
    });
    let e = build_entry(
        "dashscope",
        "qwen3.8-max",
        "Qwen3.8-Max",
        ModelKind::Chat,
        &entry,
        Some("旗舰对话模型".to_string()),
    );
    assert_eq!(e.tags, vec!["TG".to_string(), "VU".to_string(), "Reasoning".to_string()]);
    assert_eq!(e.features, vec!["function-calling".to_string(), "structured-outputs".to_string(), "cache".to_string()]);
    assert_eq!(e.vendor_tag.as_deref(), Some("qwen"));
    assert_eq!(e.inference_provider.as_deref(), Some("aliyun-bailian"));
    assert_eq!(e.published_at.as_deref(), Some("2026-08-01 12:00:00"));
    assert_eq!(e.input_modalities, vec!["Text".to_string(), "Image".to_string(), "Video".to_string()]);
    assert_eq!(e.output_modalities, vec!["Text".to_string()]);
    let caps = e.capabilities.unwrap();
    assert!(caps.tools && caps.vision && caps.parallel_tool_calls);
    let reasoning = caps.reasoning.expect("reasoning 应从 model_info 抽取");
    assert_eq!(reasoning.max_tokens, Some(262_144));
    assert_eq!(reasoning.input_tokens, Some(983_616));
    assert_eq!(reasoning.output_tokens, Some(131_072));
}

#[test]
fn build_entry_v2_no_reasoning_for_generation_models() {
    // 生图/视频模型 model_info 为 null → reasoning 留空，不推断。
    let entry = json!({
        "model": "wanx2.1-t2i-plus",
        "name": "Wanx 2.1 T2I Plus",
        "capabilities": ["IG"],
        "provider": "wan",
        "inference_metadata": {
            "request_modality": ["Text"],
            "response_modality": ["Image"]
        }
    });
    let e = build_entry(
        "dashscope",
        "wanx2.1-t2i-plus",
        "Wanx 2.1 T2I Plus",
        ModelKind::ImageGeneration,
        &entry,
        None,
    );
    assert_eq!(e.tags, vec!["IG".to_string()]);
    assert_eq!(e.vendor_tag.as_deref(), Some("wan"));
    assert_eq!(e.input_modalities, vec!["Text".to_string()]);
    assert_eq!(e.output_modalities, vec!["Image".to_string()]);
    assert!(e.capabilities.unwrap().reasoning.is_none());
}

/// 真实 API 冒烟（默认忽略）：验证 DashScope 全量同步（5 页 494 条）后 V2 字段正确。
/// 运行：`$env:DASHSCOPE_API_KEY="sk-..." ; cargo test -p ava-providers
/// real_models_sync_v2 -- --ignored --nocapture`
#[tokio::test]
#[ignore = "真实 API 冒烟：需 DASHSCOPE_API_KEY 环境变量"]
async fn real_models_sync_v2() {
    let key = std::env::var("DASHSCOPE_API_KEY").expect("需要设置 DASHSCOPE_API_KEY");
    let source = DashScopeSource::new("dashscope".into(), key, DASHSCOPE_NATIVE.into());
    let models = source.list_models().await;
    println!("[sync] total models: {}", models.len());
    // 全量 494 条（5 页 × 100 + 尾页）。
    assert!(models.len() >= 494, "期望至少 494 条，实际 {}", models.len());
    // 每条都有 tags 且非空。
    for m in &models {
        assert!(!m.tags.is_empty(), "模型 {} 缺少 tags（capabilities 为空）", m.model_id);
        assert!(!m.input_modalities.is_empty() || !m.output_modalities.is_empty(),
            "模型 {} 缺少模态", m.model_id);
    }
    // 抽样验证分类细分：IG → 文生图 / 图文生图；VG → 文生视频 / 参考生成视频。
    let ig = models.iter().find(|m| m.tags.contains(&"IG".to_string())).unwrap();
    println!("[sync] sample IG: {} tags={:?} req={:?} resp={:?}",
        ig.model_id, ig.tags, ig.input_modalities, ig.output_modalities);
    assert_eq!(ig.kind, ModelKind::ImageGeneration);
    let vg = models.iter().find(|m| m.tags.contains(&"VG".to_string())).unwrap();
    println!("[sync] sample VG: {} tags={:?} req={:?} resp={:?}",
        vg.model_id, vg.tags, vg.input_modalities, vg.output_modalities);
    assert_eq!(vg.kind, ModelKind::VideoGeneration);
    // 对话模型：tags 含 TG/VU/Reasoning。
    let chat = models.iter().find(|m| m.tags.contains(&"TG".to_string())).unwrap();
    println!("[sync] sample TG: {} tags={:?}", chat.model_id, chat.tags);
    assert_eq!(chat.kind, ModelKind::Chat);
    // 供应商标签 vendor_tag 非空。
    assert!(models.iter().all(|m| m.vendor_tag.is_some()),
        "存在模型的 vendor_tag 为空（DashScope provider 字段缺失）");
}
