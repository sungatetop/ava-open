//! 事件与事件汇。
//!
//! [`EventSink`] 为**同步**闭包：Rust 侧工具
//! 进度回调是同步闭包，无法在同步上下文 await async sink；而事件消费方实际
//! 总是经无界 channel 排队，同步 sink 不损失任何语义。订阅者按序 await 的
//! 语义上移至高层（对齐设计偏离记录 #4）。

use std::sync::Arc;

use ava_providers::Usage;

use crate::message::AgentMessage;
use crate::stream::{StreamDelta, StreamingAssistant};
use crate::tool::{AgentToolResult, ToolPartial};

/// run 收口原因（编排据此决策续跑，如「编排拉起策略」与 reactive 自愈门控）。
/// 内核事件（[`AgentEvent::TurnEnd`] / [`AgentEvent::AgentEnd`]）随行携带，
/// 宿主不再经状态镜像重算终态（对齐 dsh `turn/end.reason`、cc `result.subtype`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnReason {
    /// 自然收口：turn 收口后无新轮输入（含宿主 `should_stop_after_turn` 主动停）。
    Completed,
    /// 取消收口：请求前/批次后取消，或 provider 侧 `Aborted`。
    Aborted,
    /// 错误收口：provider 错误进流（`stop_reason = Error`）。
    Error,
    /// 步上限收口：工具步数达 `max_tool_steps`。
    LimitReached,
}

/// Agent run 全程事件。
#[derive(Debug, Clone)]
pub enum AgentEvent {
    AgentStart,
    /// turn 开始（每 turn 一次，`turn` 为轮序号；对齐 dsh `turn/start`）。
    TurnStart { turn: u32 },
    /// 步开始（turn 内第 `step` 步；对齐 dsh `step/start`——发射于消息公告前）。
    StepStart { turn: u32, step: u32 },
    MessageStart { message: AgentMessage },
    /// 仅 assistant 流式期间发射，`delta` 为增量、`message` 为部分快照。
    MessageUpdate { message: StreamingAssistant, delta: StreamDelta },
    MessageEnd { message: AgentMessage },
    ToolExecutionStart {
        turn: u32,
        step: u32,
        tool_call_id: String,
        tool_name: String,
        args: serde_json::Value,
    },
    ToolExecutionUpdate { tool_call_id: String, partial: ToolPartial },
    ToolExecutionEnd {
        turn: u32,
        step: u32,
        tool_call_id: String,
        tool_name: String,
        result: AgentToolResult,
        is_error: bool,
    },
    /// 传输层流级重试（合成事件）：原尝试部分流式内容作废，UI 应重置流式行。
    ProviderRetrying { attempt: u32, max_retries: u32, delay_ms: u64, reason: String },
    /// 步结束（对齐 dsh `step/end` 的 finally 语义：工具批次落定后发射，
    /// 错误/取消步同样发射；`usage` 为本步 assistant 的用量）。
    StepEnd { turn: u32, step: u32, usage: Usage },
    /// turn 收口（每 turn 一次，语义对齐 dsh `turn/end`：轻载荷
    /// `{turn, reason}`——`reason` 为本 turn 收口原因；run 级终态由
    /// [`AgentEvent::AgentEnd`] 权威携带）。
    TurnEnd { turn: u32, reason: TurnReason },
    /// run 收口：本次 run 新增的全部消息 + 终态原因（对齐 cc `result`
    /// 一帧说清——status/reason 由内核权威判定，宿主直接投影不再重算）。
    AgentEnd { messages: Vec<AgentMessage>, reason: TurnReason },
}

/// 事件汇：loop 只依赖此 sink。
pub type EventSink = Arc<dyn Fn(AgentEvent) + Send + Sync>;

/// 便捷适配：返回 `(sink, receiver)` 供消费方按序订阅。
pub fn event_channel() -> (EventSink, tokio::sync::mpsc::UnboundedReceiver<AgentEvent>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: EventSink = Arc::new(move |event| {
        let _ = tx.send(event);
    });
    (sink, rx)
}
