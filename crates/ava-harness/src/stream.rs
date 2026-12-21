//! LLM 流式端口。
//!
//! 错误契约：[`LlmStream::stream`] **不返回 `Err`**；
//! 传输层失败由实现方编码为流内 [`LlmStreamItem::Done`]，以
//! `AssistantMessage { stop_reason: Error|Aborted, error_message }` 收尾。

use ava_providers::{InputMessage, ReasoningEffort, ThinkingFormat, ThinkingConfig, ToolDefinition};
use futures_util::future::BoxFuture;
use futures_util::Stream;
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

use crate::message::AssistantMessage;

/// 一次 LLM 请求上下文：`convert_to_llm` 之后的请求形态。
#[derive(Clone)]
pub struct LlmRequestContext {
    pub model: String,
    pub system_prompt: Option<String>,
    pub messages: Vec<InputMessage>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: u32,
    /// 流式 usage 回传开关（per-route 兼容性声明，见
    /// `ava_providers::MessageRequest::stream_usage`）；缺省 true。
    pub stream_usage: bool,
    /// 采样温度覆盖；`None` 用 provider/模型默认。
    pub temperature: Option<f32>,
    /// 核采样阈值覆盖；`None` 不下发（用模型默认）。
    pub top_p: Option<f32>,
    /// Top-K 采样覆盖；`None` 不下发（用模型默认）。
    pub top_k: Option<u32>,
    /// 思考模式开关覆盖；`None` 不干预（跟随模型默认）。
    pub thinking: Option<ThinkingConfig>,
    /// 思考强度档位覆盖；`None` 不干预（`Off` 为显式关闭，语义不同）。
    pub reasoning_effort: Option<ReasoningEffort>,
    /// 模型级推理档位声明（档位 → 线协议拼写）；`None` = 枚举名透传。
    pub reasoning_efforts: Option<BTreeMap<ReasoningEffort, String>>,
    /// 思考开关的线协议形态（per-route，ADR-001）；`None` → DeepSeek 形态。
    pub thinking_format: Option<ThinkingFormat>,
    /// 取消令牌：实现方应在流式期间协作式响应——取消时停止消费上游并以
    /// `Aborted` 收尾消息落定（run 层在请求前另有取消检查点）。
    pub cancel: CancellationToken,
}

/// 流式事件流。
pub type LlmEventStream = Box<dyn Stream<Item = LlmStreamItem> + Send + Unpin>;

/// 流内条目：增量 delta、重试通知或最终落定消息。
#[derive(Debug, Clone, PartialEq)]
pub enum LlmStreamItem {
    Delta(StreamDelta),
    /// 传输层流级重试通知（合成事件）：原尝试的部分增量全部作废，
    /// 消费方应重置累积状态；后续 Done 仅含最后一次尝试的内容。
    Retrying { attempt: u32, max_retries: u32, delay_ms: u64, reason: String },
    /// 流落定：最终 assistant 消息（含 stop_reason/usage）。错误进流契约的
    /// 唯一权威出口——`Done` 之后不得再有条目。
    Done(AssistantMessage),
}

/// 流式内容增量（覆盖 text / thinking / toolCall-input 三类）。
#[derive(Debug, Clone, PartialEq)]
pub enum StreamDelta {
    Text { text: String },
    Thinking { thinking: String },
    /// 工具调用块开始（id/name 此时已确定）。
    ToolCallStart { index: usize, id: String, name: String },
    /// 工具调用参数的 JSON 增量。
    ToolCallInput { index: usize, partial_json: String },
    /// 内容块结束标记（index 对应上述块的序号）。
    BlockStop { index: usize },
}

/// 流式期间的 assistant 部分快照（随增量累积，供 UI 实时展示）。
pub type StreamingAssistant = AssistantMessage;

/// LLM 流式端口。端口以 `Arc<dyn LlmStream>` 注入，trait 方法显式返回
/// `BoxFuture`（dyn 兼容要求返回类型具名；禁 `#[async_trait]`）。
pub trait LlmStream: Send + Sync {
    fn stream(&self, ctx: &LlmRequestContext) -> BoxFuture<'_, LlmEventStream>;
}
