//! `summarizer` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::compaction::tokens::approx_messages_tokens;
use crate::message::{AssistantMessage, CustomMessage, ToolResultMessage};
use ava_providers::types::{MessageResponse, Usage};
use ava_providers::{EventStream, ProviderKind};

/// 返回固定响应的测试 Provider（捕获请求供断言）。
struct FixedProvider {
    content: Vec<ContentBlock>,
    captured: std::sync::Mutex<Option<MessageRequest>>,
}

#[async_trait::async_trait]
impl Provider for FixedProvider {
    async fn send_message(
        &self,
        request: &MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> Result<MessageResponse, ava_providers::ApiError> {
        *self.captured.lock().unwrap() = Some(request.clone());
        Ok(MessageResponse {
            model: "test-model".into(),
            content: self.content.clone(),
            usage: Usage::default(),
            stop_reason: Some("end_turn".into()),
            request_id: None,
        })
    }

    async fn stream_message(
        &self,
        _request: &MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> Result<EventStream, ava_providers::ApiError> {
        Ok(Box::new(futures_util::stream::empty()))
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }
}

/// 空 ctx（默认转换；工具面未装配的构造初值形态）。
fn test_ctx() -> CompactionRequestContext {
    CompactionRequestContext {
        system: None,
        tools: Vec::new(),
        convert: crate::agent_runtime::basic_convert_to_llm(),
    }
}

#[tokio::test]
async fn stub_concatenates_text_blocks() {
    let messages = vec![
        AgentMessage::user_text("hello"),
        AgentMessage::Assistant(AssistantMessage::text("m", "hi there")),
        AgentMessage::Custom(CustomMessage { kind: "k".into(), payload: serde_json::Value::Null }),
    ];
    let summary = StubSummarizer.compact(&messages, &test_ctx()).await;
    assert_eq!(summary, Some("[compacted] hello hi there ".to_string()));
}

#[tokio::test]
async fn stub_empty_history_returns_none() {
    assert_eq!(StubSummarizer.compact(&[], &test_ctx()).await, None);
}

#[tokio::test]
async fn provider_summarizer_formats_summary_tags() {
    let provider = Arc::new(FixedProvider {
        content: vec![ContentBlock::Text {
            text: "<analysis>\ndetails\n</analysis>\n<summary>\nKeep this.\n</summary>".into(),
        }],
        captured: std::sync::Mutex::new(None),
    });
    let summarizer = ProviderSummarizer::new(provider, "test-model");
    let messages = vec![AgentMessage::user_text("long history")];
    assert_eq!(
        summarizer.compact(&messages, &test_ctx()).await,
        Some("Keep this.".to_string())
    );
}

#[tokio::test]
async fn provider_summarizer_replays_request_prefix() {
    // KV cache 前缀复用：请求重放原 system + tools + 影子区间消息（同源
    // convert 产物），压缩指令为末尾追加的 user 消息（dsh 同款组装）。
    let provider = Arc::new(FixedProvider {
        content: vec![ContentBlock::Text { text: "<summary>\nok\n</summary>".into() }],
        captured: std::sync::Mutex::new(None),
    });
    let ctx = CompactionRequestContext {
        system: Some("You are a helpful assistant.".into()),
        tools: vec![ava_providers::ToolDefinition {
            name: "read_file".into(),
            description: None,
            input_schema: serde_json::json!({"type": "object"}),
        }],
        convert: crate::agent_runtime::basic_convert_to_llm(),
    };
    let summarizer = ProviderSummarizer::new(
        Arc::clone(&provider) as Arc<dyn Provider>,
        "test-model",
    );
    let messages = vec![
        AgentMessage::user_text("hello"),
        AgentMessage::Assistant(AssistantMessage::text("m", "hi")),
        AgentMessage::user_text("fix it"),
    ];
    assert_eq!(summarizer.compact(&messages, &ctx).await, Some("ok".to_string()));

    let captured = provider.captured.lock().unwrap().clone().expect("request captured");
    assert_eq!(captured.system, ctx.system);
    // ToolDefinition 无 PartialEq：按名字断言工具面一致。
    assert_eq!(
        captured.tools.as_ref().map(|ts| ts.iter().map(|t| t.name.clone()).collect::<Vec<_>>()),
        Some(vec!["read_file".to_string()])
    );
    // 影子区间原样重放（转换产物为真前缀），指令在末尾。
    let expected_prefix = (ctx.convert)(&messages);
    let (prefix, tail) = captured.messages.split_at(captured.messages.len() - 1);
    assert_eq!(prefix, expected_prefix.as_slice());
    assert_eq!(tail[0].role, Role::User);
    let instruction = match &tail[0].content[0] {
        InputContentBlock::Text { text } => text.as_str(),
        _ => panic!("压缩指令必须是文本块"),
    };
    assert!(instruction.starts_with("The conversation history is provided in the messages above."));
    assert!(instruction.contains("Do NOT call any tools"));
}

#[tokio::test]
async fn provider_summarizer_empty_content_is_failure() {
    // 空 content（思考型模型耗尽预算的实测故障形态）视为压缩失败。
    let provider = Arc::new(FixedProvider { content: Vec::new(), captured: std::sync::Mutex::new(None) });
    let summarizer = ProviderSummarizer::new(provider, "test-model");
    let messages = vec![AgentMessage::user_text("long history")];
    assert_eq!(summarizer.compact(&messages, &test_ctx()).await, None);
}

#[tokio::test]
async fn provider_summarizer_empty_history_short_circuits() {
    // 空历史不发起模型调用（FixedProvider 对任何请求都成功，None 只能来自短路）。
    let provider = Arc::new(FixedProvider {
        content: vec![ContentBlock::Text { text: "would be summary".into() }],
        captured: std::sync::Mutex::new(None),
    });
    let summarizer = ProviderSummarizer::new(provider, "test-model");
    assert_eq!(summarizer.compact(&[], &test_ctx()).await, None);
}

#[test]
fn fit_start_keeps_newest_messages_and_skips_orphan_tool_results() {
    // 预算不足时自最旧端裁剪；起点落在 tool result 上时前进（孤立结果供应商拒收）。
    let messages = vec![
        AgentMessage::user_text("old ".repeat(1_000)),
        AgentMessage::user_text("mid ".repeat(1_000)),
        AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "call-1".into(),
            tool_name: "read_file".into(),
            content: vec![ContentBlock::Text { text: "result".into() }],
            is_error: false,
            details: serde_json::Value::Null,
            added_tool_names: Vec::new(),
        }),
        AgentMessage::user_text("new"),
    ];
    let full = approx_messages_tokens(&messages);
    // 差一点装不下 → 丢最旧一条，起点停在非 tool result 上。
    let tight = fit_start(&messages, 0, full - 1);
    assert_eq!(tight, 1);
    assert!(!matches!(messages[tight], AgentMessage::ToolResult(_)));
    // 预算充足：全量重放（起点 0，KV cache 前缀复用形态不变）。
    assert_eq!(fit_start(&messages, 0, full), 0);
    // 单条消息自身超预算：至少保留最新一条（不返回 len 造成空重放）。
    assert_eq!(fit_start(&messages, 0, 0), messages.len() - 1);
    // 空历史：起点 0（由调用方短路）。
    assert_eq!(fit_start(&[], 0, 0), 0);
}

#[tokio::test]
async fn provider_summarizer_trims_input_to_window_budget() {
    // 死锁防护：把远超窗口的影子区间交给摘要器时，必须先裁剪再发请求——
    // 否则摘要请求自身 400（会话越接近上限越压不动）。
    let provider = Arc::new(FixedProvider {
        content: vec![ContentBlock::Text { text: "<summary>\nok\n</summary>".into() }],
        captured: std::sync::Mutex::new(None),
    });
    let summarizer = ProviderSummarizer::new(Arc::clone(&provider) as Arc<dyn Provider>, "test-model");
    // 每条 ~25K token（100K ASCII 字符 / 4），20 条 ≈ 500K ≫ 200K 窗口。
    let messages: Vec<AgentMessage> = (0..20)
        .map(|i| AgentMessage::user_text(format!("msg{i} {}", "x".repeat(100_000))))
        .collect();
    assert_eq!(summarizer.compact(&messages, &test_ctx()).await, Some("ok".to_string()));

    let captured = provider.captured.lock().unwrap().clone().expect("request captured");
    // 末条为压缩指令，其余为重放区间：必须少于全量 20 条，且保留最新消息。
    assert!(captured.messages.len() < messages.len() + 1, "超预算必须裁剪重放区间");
    let first = match &captured.messages[0].content[0] {
        InputContentBlock::Text { text } => text.clone(),
        _ => panic!("重放首条必须是文本块"),
    };
    assert!(!first.starts_with("msg0 "), "裁剪应丢弃最旧消息");
    let ctx = test_ctx();
    let replayed = (ctx.convert)(&messages);
    let last_message = replayed.last().cloned().expect("非空历史");
    assert_eq!(captured.messages[captured.messages.len() - 2].content, last_message.content);
}

#[test]
fn render_skips_custom_and_non_text_blocks() {
    let messages = vec![
        AgentMessage::user_text("question"),
        AgentMessage::Custom(CustomMessage { kind: "ui".into(), payload: serde_json::Value::Null }),
        AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "t".into(),
            content: vec![ContentBlock::Text { text: "result".into() }],
            details: serde_json::Value::Null,
            is_error: false,
            added_tool_names: Vec::new(),
        }),
    ];
    let rendered = render(&messages);
    assert!(rendered.contains("<user>\nquestion\n</user>"));
    assert!(rendered.contains("<tool>\nresult\n</tool>"));
    assert!(!rendered.contains("ui"));
}
