//! [`ava_providers::Provider`] → [`LlmStream`] 适配层。
//!
//! 把 `stream_message` 的事件流归一为 harness 的 [`LlmStreamItem`] 流：
//!
//! - **错误进流**：`stream_message` 返回 `Err`、上游 `Err` 或流内
//!   `StreamEvent::Error` 均编码为 `stop_reason = Error` 的 [`LlmStreamItem::Done`]
//!   收尾；上游未以 `MessageStop` 结束同样视为传输错误。
//! - **取消竞速**：上游 `Pending` 时同时 poll 取消令牌；取消立即以
//!   `stop_reason = Aborted` 落定（保留已累积的部分内容），不再消费上游。
//! - **块累积**：text/thinking 增量透传为 [`StreamDelta`]；工具调用兼容两条
//!   路径——openai 风格在 `ContentBlockStart` 携带完整 input，anthropic 风格
//!   先发块再以 `InputJsonDelta` 累积 JSON 片段（落定时以片段为权威）。

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;

use ava_providers::{
    ContentBlock, ContentBlockDelta, EventStream, MessageRequest, Provider, StreamEvent, Usage,
};
use futures_util::future::BoxFuture;
use futures_util::{Stream, StreamExt};
use tokio_util::sync::WaitForCancellationFutureOwned;

use crate::message::{AssistantMessage, StopReason};
use crate::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem, StreamDelta};

/// 以 [`Provider`] 实现 [`LlmStream`] 端口，供 [`crate::run_agent_loop`] 注入。
pub struct ProviderLlmStream {
    provider: Arc<dyn Provider>,
}

impl ProviderLlmStream {
    pub fn new(provider: Arc<dyn Provider>) -> Self {
        Self { provider }
    }
}

impl LlmStream for ProviderLlmStream {
    fn stream(&self, ctx: &LlmRequestContext) -> BoxFuture<'_, LlmEventStream> {
        let provider = Arc::clone(&self.provider);
        let ctx = ctx.clone();
        Box::pin(async move {
            match provider.stream_message(&build_request(&ctx), None).await {
                Ok(events) => normalize_events(events, ctx),
                Err(e) => {
                    // provider 请求失败必须留痕（status/响应体经 Display 概括），
                    // 否则服务端故障只能靠外部复现排查。
                    tracing::warn!(model = %ctx.model, error = %e, "provider stream request failed");
                    error_done_stream(&ctx.model, e.to_string())
                }
            }
        })
    }
}

/// 由 [`LlmRequestContext`] 组装 `stream=true` 的 [`MessageRequest`]。
fn build_request(ctx: &LlmRequestContext) -> MessageRequest {
    MessageRequest {
        model: ctx.model.clone(),
        max_tokens: ctx.max_tokens,
        stream_usage: ctx.stream_usage,
        temperature: ctx.temperature,
        top_p: ctx.top_p,
        top_k: ctx.top_k,
        thinking: ctx.thinking.clone(),
        reasoning_effort: ctx.reasoning_effort,
        reasoning_efforts: ctx.reasoning_efforts.clone(),
        thinking_format: ctx.thinking_format,
        messages: ctx.messages.clone(),
        system: ctx.system_prompt.clone(),
        tools: if ctx.tools.is_empty() { None } else { Some(ctx.tools.clone()) },
        stream: true,
        ..MessageRequest::default()
    }
}

/// 把 provider 事件流归一为 harness 流（公开：宿主可对自定义事件来源复用）。
pub fn normalize_events(events: EventStream, ctx: LlmRequestContext) -> LlmEventStream {
    Box::new(ProviderEventStream {
        events,
        cancelled: Box::pin(ctx.cancel.clone().cancelled_owned()),
        text: String::new(),
        thinking: String::new(),
        tools: BTreeMap::new(),
        usage: None,
        stop_reason: None,
        finished: false,
        ctx,
    })
}

/// 单条错误收尾流（`stream_message` 立即失败时）。
fn error_done_stream(model: &str, message: String) -> LlmEventStream {
    Box::new(futures_util::stream::iter(vec![LlmStreamItem::Done(
        AssistantMessage {
            stop_reason: StopReason::Error,
            error_message: Some(message),
            ..AssistantMessage::empty(model)
        },
    )]))
}

/// 工具调用的累积态。
struct ToolAcc {
    id: String,
    name: String,
    /// `ContentBlockStart` 携带的 input（openai 路径为完整对象）。
    input: serde_json::Value,
    /// `InputJsonDelta` 片段累积（anthropic 路径；非空时落定以此为准）。
    json_acc: Option<String>,
}

/// 归一流：消费 `Result<StreamEvent>`，产出 [`LlmStreamItem`]。
struct ProviderEventStream {
    events: EventStream,
    cancelled: Pin<Box<WaitForCancellationFutureOwned>>,
    text: String,
    thinking: String,
    tools: BTreeMap<usize, ToolAcc>,
    usage: Option<Usage>,
    stop_reason: Option<String>,
    finished: bool,
    ctx: LlmRequestContext,
}

impl Stream for ProviderEventStream {
    type Item = LlmStreamItem;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Option<LlmStreamItem>> {
        if self.finished {
            return Poll::Ready(None);
        }
        // 取消检查点（每次 poll 入口）。
        if self.ctx.cancel.is_cancelled() {
            self.finished = true;
            return Poll::Ready(Some(LlmStreamItem::Done(self.aborted_message())));
        }
        loop {
            match self.events.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(event))) => {
                    if let Some(item) = self.translate(event) {
                        return Poll::Ready(Some(item));
                    }
                    // 无输出条目的事件（MessageStart/MessageDelta 等）继续消化。
                }
                Poll::Ready(Some(Err(e))) => {
                    // 流中断/服务端断流（SSE 半途 Err）：同样零上抛日志的单点，
                    // 不留痕则表现为「流挂起 N 秒后无解释失败」。
                    tracing::warn!(model = %self.ctx.model, error = %e, "provider stream interrupted");
                    self.finished = true;
                    return Poll::Ready(Some(LlmStreamItem::Done(self.error_message(e.to_string()))));
                }
                Poll::Ready(None) => {
                    self.finished = true;
                    let mut message = self.finalize_message();
                    message.stop_reason = StopReason::Error;
                    message.error_message = Some("provider stream ended without MessageStop".into());
                    return Poll::Ready(Some(LlmStreamItem::Done(message)));
                }
                Poll::Pending => {
                    // 上游等待中：同时订阅取消唤醒，取消时立即收尾。
                    return match self.cancelled.as_mut().poll(cx) {
                        Poll::Ready(()) => {
                            self.finished = true;
                            Poll::Ready(Some(LlmStreamItem::Done(self.aborted_message())))
                        }
                        Poll::Pending => Poll::Pending,
                    };
                }
            }
        }
    }
}

impl ProviderEventStream {
    /// 翻译一条 provider 事件；`None` 表示该事件不产生输出条目。
    fn translate(&mut self, event: StreamEvent) -> Option<LlmStreamItem> {
        match event {
            StreamEvent::MessageStart => None,
            // 流级重试：原尝试部分增量作废，清空全部累积态（最终 Done 仅含
            // 最后一次尝试内容，保证结算消息与 transcript 一致）。
            StreamEvent::Retrying { attempt, max_retries, delay_ms, reason } => {
                self.text.clear();
                self.thinking.clear();
                self.tools.clear();
                self.usage = None;
                self.stop_reason = None;
                Some(LlmStreamItem::Retrying { attempt, max_retries, delay_ms, reason })
            }
            StreamEvent::ContentBlockStart { index, block: ContentBlock::ToolUse { id, name, input } } => {
                self.tools.insert(index, ToolAcc { id: id.clone(), name: name.clone(), input, json_acc: None });
                Some(LlmStreamItem::Delta(StreamDelta::ToolCallStart { index, id, name }))
            }
            StreamEvent::ContentBlockStart { block: ContentBlock::Text { text }, .. } if !text.is_empty() => {
                self.text.push_str(&text);
                Some(LlmStreamItem::Delta(StreamDelta::Text { text }))
            }
            StreamEvent::ContentBlockStart { block: ContentBlock::Thinking { thinking }, .. }
                if !thinking.is_empty() =>
            {
                self.thinking.push_str(&thinking);
                Some(LlmStreamItem::Delta(StreamDelta::Thinking { thinking }))
            }
            StreamEvent::ContentBlockStart { .. } => None,
            StreamEvent::ContentBlockDelta { index, delta } => match delta {
                ContentBlockDelta::TextDelta { text } if !text.is_empty() => {
                    self.text.push_str(&text);
                    Some(LlmStreamItem::Delta(StreamDelta::Text { text }))
                }
                ContentBlockDelta::ThinkingDelta { thinking } if !thinking.is_empty() => {
                    self.thinking.push_str(&thinking);
                    Some(LlmStreamItem::Delta(StreamDelta::Thinking { thinking }))
                }
                ContentBlockDelta::InputJsonDelta { partial_json } => {
                    // anthropic 路径：块先于片段出现；孤儿片段（无对应块）忽略。
                    let acc = self.tools.get_mut(&index)?;
                    acc.json_acc.get_or_insert_with(String::new).push_str(&partial_json);
                    Some(LlmStreamItem::Delta(StreamDelta::ToolCallInput { index, partial_json }))
                }
                ContentBlockDelta::TextDelta { .. } | ContentBlockDelta::ThinkingDelta { .. } => None,
            },
            StreamEvent::ContentBlockStop { index } => {
                Some(LlmStreamItem::Delta(StreamDelta::BlockStop { index }))
            }
            StreamEvent::MessageDelta { usage, stop_reason } => {
                if usage.is_some() {
                    self.usage = usage;
                }
                if stop_reason.is_some() {
                    self.stop_reason = stop_reason;
                }
                None
            }
            StreamEvent::MessageStop => {
                self.finished = true;
                Some(LlmStreamItem::Done(self.finalize_message()))
            }
            StreamEvent::Error { message } => {
                self.finished = true;
                Some(LlmStreamItem::Done(self.error_message(message)))
            }
        }
    }

    /// 以累积态落定 assistant 消息（内容块顺序：thinking → text → toolUse 按块序）。
    fn finalize_message(&self) -> AssistantMessage {
        let mut content = Vec::new();
        if !self.thinking.is_empty() {
            content.push(ContentBlock::Thinking { thinking: self.thinking.clone() });
        }
        if !self.text.is_empty() {
            content.push(ContentBlock::Text { text: self.text.clone() });
        }
        for acc in self.tools.values() {
            // 有 JSON 片段累积时以片段为权威；解析失败回退块自带 input。
            let input = match &acc.json_acc {
                Some(json) if !json.is_empty() => {
                    serde_json::from_str(json).unwrap_or_else(|_| acc.input.clone())
                }
                _ => acc.input.clone(),
            };
            content.push(ContentBlock::ToolUse { id: acc.id.clone(), name: acc.name.clone(), input });
        }
        AssistantMessage {
            content,
            stop_reason: self
                .stop_reason
                .as_deref()
                .map(StopReason::from_provider)
                .unwrap_or(StopReason::EndTurn),
            error_message: None,
            usage: self.usage.clone().unwrap_or_default(),
            model: self.ctx.model.clone(),
        }
    }

    /// 错误收尾（保留已累积的部分内容）。
    fn error_message(&self, message: String) -> AssistantMessage {
        AssistantMessage {
            stop_reason: StopReason::Error,
            error_message: Some(message),
            ..self.finalize_message()
        }
    }

    /// 取消收尾（保留已累积的部分内容）。
    fn aborted_message(&self) -> AssistantMessage {
        AssistantMessage {
            stop_reason: StopReason::Aborted,
            error_message: Some("cancelled".into()),
            ..self.finalize_message()
        }
    }
}
