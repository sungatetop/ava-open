//! M4：provider 事件流归一断言——delta 透传、双路径工具调用累积、
//! 错误进流（Error 事件 / 上游 Err / 无 MessageStop）、取消竞速。
//!
//! 文件级放行 unwrap：clippy 的 test 豁免只覆盖 `#[test]` 函数体，
//! 不覆盖测试文件中的普通辅助 fn（与 tests/common/mod.rs 同因）。

#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use ava_harness::{LlmRequestContext, LlmStreamItem, StreamDelta, normalize_events};
use ava_providers::{ApiError, ContentBlock, ContentBlockDelta, Result, StreamEvent, Usage};
use common::{MODEL, text_of};
use futures_util::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;

/// 测试用请求上下文（消息/工具为空，归一测试只关心流形态）。
fn ctx(cancel: CancellationToken) -> LlmRequestContext {
    LlmRequestContext {
        model: MODEL.into(),
        system_prompt: None,
        messages: Vec::new(),
        tools: Vec::new(),
        max_tokens: 1024,
        stream_usage: true,
        temperature: None,
        top_p: None,
        top_k: None,
        thinking: None,
        reasoning_effort: None,
        reasoning_efforts: None,
        thinking_format: None,
        cancel,
    }
}

/// 归一并收集全部条目。
async fn collect(items: Vec<Result<StreamEvent>>, cancel: CancellationToken) -> Vec<LlmStreamItem> {
    let events: Box<dyn Stream<Item = Result<StreamEvent>> + Send + Unpin> = Box::new(futures_util::stream::iter(items));
    let mut normalized = normalize_events(events, ctx(cancel));
    let mut items = Vec::new();
    while let Some(item) = normalized.next().await {
        items.push(item);
    }
    items
}

/// 完整文本轮事件序列（openai 形态：usage 与 finish 分属两个 MessageDelta）。
fn text_events() -> Vec<Result<StreamEvent>> {
    vec![
        Ok(StreamEvent::MessageStart),
        Ok(StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta { text: "he".into() },
        }),
        Ok(StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta { text: "llo".into() },
        }),
        Ok(StreamEvent::MessageDelta {
            usage: Some(Usage { input_tokens: 10, output_tokens: 5, cache_read: 0, cache_write: 0 }),
            stop_reason: None,
        }),
        Ok(StreamEvent::MessageDelta { usage: None, stop_reason: Some("stop".into()) }),
        Ok(StreamEvent::MessageStop),
    ]
}

#[tokio::test]
async fn text_turn_translates_deltas_and_done() {
    let items = collect(text_events(), CancellationToken::new()).await;

    assert_eq!(
        items,
        vec![
            LlmStreamItem::Delta(StreamDelta::Text { text: "he".into() }),
            LlmStreamItem::Delta(StreamDelta::Text { text: "llo".into() }),
            LlmStreamItem::Done(ava_harness::AssistantMessage {
                content: vec![ContentBlock::Text { text: "hello".into() }],
                stop_reason: ava_harness::StopReason::EndTurn,
                error_message: None,
                usage: Usage { input_tokens: 10, output_tokens: 5, cache_read: 0, cache_write: 0 },
                model: MODEL.into(),
            }),
        ]
    );
}

#[tokio::test]
async fn openai_tool_call_keeps_complete_input() {
    // openai 路径：ContentBlockStart 携带完整 input，无 InputJsonDelta。
    let items = collect(
        vec![
            Ok(StreamEvent::ContentBlockStart {
                index: 0,
                block: ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "read_file".into(),
                    input: serde_json::json!({ "path": "a.ts" }),
                },
            }),
            Ok(StreamEvent::MessageDelta { usage: None, stop_reason: Some("tool_calls".into()) }),
            Ok(StreamEvent::MessageStop),
        ],
        CancellationToken::new(),
    )
    .await;

    assert_eq!(
        items,
        vec![
            LlmStreamItem::Delta(StreamDelta::ToolCallStart {
                index: 0,
                id: "c1".into(),
                name: "read_file".into(),
            }),
            LlmStreamItem::Done(ava_harness::AssistantMessage {
                content: vec![ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "read_file".into(),
                    input: serde_json::json!({ "path": "a.ts" }),
                }],
                stop_reason: ava_harness::StopReason::ToolUse,
                error_message: None,
                usage: Usage::default(),
                model: MODEL.into(),
            }),
        ]
    );
}

#[tokio::test]
async fn anthropic_tool_call_accumulates_json_fragments() {
    // anthropic 路径：块 input 为占位 {}，片段累积后以片段为权威。
    let items = collect(
        vec![
            Ok(StreamEvent::ContentBlockStart {
                index: 0,
                block: ContentBlock::ToolUse { id: "c1".into(), name: "read_file".into(), input: serde_json::json!({}) },
            }),
            Ok(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::InputJsonDelta { partial_json: "{\"path\":".into() },
            }),
            Ok(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::InputJsonDelta { partial_json: "\"a.ts\"}".into() },
            }),
            Ok(StreamEvent::ContentBlockStop { index: 0 }),
            Ok(StreamEvent::MessageDelta { usage: None, stop_reason: Some("tool_calls".into()) }),
            Ok(StreamEvent::MessageStop),
        ],
        CancellationToken::new(),
    )
    .await;

    let Some(LlmStreamItem::Done(message)) = items.last() else {
        panic!("expected Done as last item");
    };
    assert_eq!(
        message.content,
        vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: "read_file".into(),
            input: serde_json::json!({ "path": "a.ts" }),
        }]
    );
}

#[tokio::test]
async fn error_event_yields_error_done_with_partial_content() {
    let items = collect(
        vec![
            Ok(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::TextDelta { text: "partial".into() },
            }),
            Ok(StreamEvent::Error { message: "boom".into() }),
        ],
        CancellationToken::new(),
    )
    .await;

    assert_eq!(items.len(), 2);
    let Some(LlmStreamItem::Done(message)) = items.last() else {
        panic!("expected Done as last item");
    };
    assert_eq!(message.stop_reason, ava_harness::StopReason::Error);
    assert_eq!(message.error_message.as_deref(), Some("boom"));
    // 已累积的部分内容保留（abort/error 保留 partial）。
    assert_eq!(text_of(message), "partial");
}

#[tokio::test]
async fn upstream_err_item_yields_error_done() {
    let items = collect(
        vec![Ok(StreamEvent::MessageStart), Err(ApiError::StreamEnded)],
        CancellationToken::new(),
    )
    .await;

    assert_eq!(items.len(), 1);
    let Some(LlmStreamItem::Done(message)) = items.last() else {
        panic!("expected Done as last item");
    };
    assert_eq!(message.stop_reason, ava_harness::StopReason::Error);
    assert!(message.error_message.is_some());
}

#[tokio::test]
async fn stream_end_without_message_stop_yields_error_done() {
    let items = collect(
        vec![Ok(StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta { text: "cut".into() },
        })],
        CancellationToken::new(),
    )
    .await;

    assert_eq!(items.len(), 2);
    let Some(LlmStreamItem::Done(message)) = items.last() else {
        panic!("expected Done as last item");
    };
    assert_eq!(message.stop_reason, ava_harness::StopReason::Error);
    assert_eq!(message.error_message.as_deref(), Some("provider stream ended without MessageStop"));
}

#[tokio::test]
async fn cancel_while_pending_yields_aborted_done() {
    // 两条 delta 后永久挂起：缓冲耗尽进入 Pending，取消唤醒依赖
    // cancelled future 的订阅。
    let first = futures_util::stream::iter(vec![
        Ok(StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta { text: "he".into() },
        }),
        Ok(StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::TextDelta { text: "llo".into() },
        }),
    ]);
    let rest = futures_util::stream::pending::<Result<StreamEvent>>();
    let events: Box<dyn Stream<Item = Result<StreamEvent>> + Send + Unpin> = Box::new(first.chain(rest));

    let cancel = CancellationToken::new();
    let mut normalized = normalize_events(events, ctx(cancel.clone()));

    // 缓冲内的两条 delta 立即可用。
    for expected in ["he", "llo"] {
        let item = tokio::time::timeout(Duration::from_secs(1), normalized.next()).await.unwrap().unwrap();
        assert_eq!(item, LlmStreamItem::Delta(StreamDelta::Text { text: expected.into() }));
    }

    // 挂起期间取消 → Aborted 收尾（保留 partial）。
    tokio::spawn({
        let cancel = cancel.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel.cancel();
        }
    });
    let item = tokio::time::timeout(Duration::from_secs(1), normalized.next()).await.unwrap().unwrap();
    let LlmStreamItem::Done(message) = item else {
        panic!("expected Done after cancel");
    };
    assert_eq!(message.stop_reason, ava_harness::StopReason::Aborted);
    assert_eq!(message.error_message.as_deref(), Some("cancelled"));
    assert_eq!(text_of(&message), "hello");

    // 收尾后流结束。
    assert!(normalized.next().await.is_none());
}

#[tokio::test]
async fn retrying_event_resets_accumulated_state() {
    // 流级重试合成事件：重试前的 text/usage/stop_reason 全部作废，
    // 最终 Done 仅含重试后内容。
    let items = collect(
        vec![
            Ok(StreamEvent::MessageStart),
            Ok(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::TextDelta { text: "he".into() },
            }),
            Ok(StreamEvent::Retrying {
                attempt: 1,
                max_retries: 3,
                delay_ms: 500,
                reason: "响应超时".into(),
            }),
            Ok(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::TextDelta { text: "world".into() },
            }),
            Ok(StreamEvent::MessageDelta {
                usage: Some(Usage { input_tokens: 7, output_tokens: 3, cache_read: 0, cache_write: 0 }),
                stop_reason: None,
            }),
            Ok(StreamEvent::MessageDelta { usage: None, stop_reason: Some("stop".into()) }),
            Ok(StreamEvent::MessageStop),
        ],
        CancellationToken::new(),
    )
    .await;

    assert_eq!(
        items,
        vec![
            LlmStreamItem::Delta(StreamDelta::Text { text: "he".into() }),
            LlmStreamItem::Retrying { attempt: 1, max_retries: 3, delay_ms: 500, reason: "响应超时".into() },
            LlmStreamItem::Delta(StreamDelta::Text { text: "world".into() }),
            LlmStreamItem::Done(ava_harness::AssistantMessage {
                content: vec![ContentBlock::Text { text: "world".into() }],
                stop_reason: ava_harness::StopReason::EndTurn,
                error_message: None,
                usage: Usage { input_tokens: 7, output_tokens: 3, cache_read: 0, cache_write: 0 },
                model: MODEL.into(),
            }),
        ]
    );
}
