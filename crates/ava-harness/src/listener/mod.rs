//! 监听器（Listener）：统一「观测（on_event）+ 决策（瀑布方法）」，对齐 onion。
//!
//! 迁移动机：LoopHooks 闭包体系可插拔性缺失——新增功能必须侵入式改 server 侧
//! 组合闭包。Listener 把观测与决策统一到单一 trait，瀑布 `next()` 实现
//! 「透传=观测、拦截=决策」，`ListenerCtx` 注入运行阶段（state）与计数。
//!
//! 设计对齐：
//! - 瀑布方法默认 `next(input)`（纯透传 = 观测）；覆写即在该边界拦截
//!   （对齐 onion `listener.rs`）。
//! - `turn_stopping` 串行、无 next()、无决策（对齐 onion / dsh `agent/turn-stopping`）。
//!
//! 迁移策略（双轨过渡）：新增 `Listener` + `waterfall`，与 `LoopHooks` 并存；
//! 逐步把 LoopHooks 闭包迁移到 listener impl；迁移完成后删除或降级 LoopHooks。

use std::sync::Arc;

use ava_providers::ToolCall;

use crate::event::AgentEvent;
use crate::hooks::RequestPreparation;
use crate::message::{AgentMessage, ToolResultMessage};
use crate::waterfall::{BoxFuture, Next};

/// 监听器上下文：注入运行阶段快照 + 计数。
#[derive(Clone)]
pub struct ListenerCtx {
    /// 运行阶段快照字符串（对齐 onion `Machine::snapshot()`，如 "StepStreaming"）。
    pub state: String,
    /// 当前 turn 序号（仅计数）。
    pub turn: u32,
    /// 当前 step 序号（仅计数）。
    pub step: u32,
    /// 当前模型（可被 `request` / `turn_stopping` 覆写）。
    pub model: String,
}

impl ListenerCtx {
    /// 构造上下文（runner 在 drive 循环维护 stage/turn/step/model）。
    pub fn new(state: impl Into<String>, turn: u32, step: u32, model: impl Into<String>) -> Self {
        Self {
            state: state.into(),
            turn,
            step,
            model: model.into(),
        }
    }
}

/// step 准入瀑布输入：本步领取的批次快照（对齐 onion `ClaimedInput`）。
#[derive(Clone, Debug)]
pub struct ClaimedInput {
    pub turn: u32,
    pub step: u32,
    /// 注入落位的全史 seq 坐标（当前 `context.messages.len()`，slot replace
    /// 语义的登记基准——对齐 [`crate::hooks::StepCtx::next_seq`]）。
    pub next_seq: u64,
    pub messages: Vec<AgentMessage>,
}

pub enum PreStepDecision {
    Enter { messages: Vec<AgentMessage> },
    /// 拒绝本步：领取的消息保持移除（持久取消），空轮关闭不开 step。
    Reject { reason: String },
}

/// 请求瀑布输出：请求草稿（对齐 onion `StepRoute`）。
pub struct StepRoute {
    pub draft: RequestPreparation,
}

/// 请求错误（落定失败/传输失败/取消），进 request-error 瀑布。
#[derive(Clone)]
pub struct RequestError {
    pub message: String,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryDecision {
    /// 重试（`delay_ms` = 退避等待；0 = 立即重试）。
    Retry { delay_ms: u64 },
    Abort,
}

pub enum ToolAdmission {
    Allow { call: ToolCall },
    /// 拒绝执行：合成错误 ToolResult，维持 assistant tool_use / tool_result 配对。
    /// `terminate` 为 ava 扩展（设计 §5.2）：透传参与整批终止判定（onion 无此概念）。
    Deny { call: ToolCall, reason: String, terminate: bool },
}

/// 运行阶段快照（对齐 onion `Machine::snapshot()` 的轻量投影）：runner 在 drive
/// 循环随边界推进，经 [`ListenerCtx::state`] 注入（`Display` 字符串，如
/// `"StepStreaming"`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStage {
    /// 常驻 driver 空闲等待 inbox。
    DriverIdle,
    /// turn 边界（turn_stopping 回调 / 轮间钩子 / 轮输入供给）。
    TurnBoundary,
    /// StepStart 后、请求装配前（claim 领取 / pre_step 瀑布 / commit_inputs 落盘）。
    StepPreparing,
    /// 请求装配（transform_context / request 瀑布）。
    StepRequesting,
    /// 流式请求。
    StepStreaming,
    /// 工具批次执行。
    StepExecuting,
    /// StepEnd + 续跑判定。
    StepSettling,
}

impl std::fmt::Display for RunStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::DriverIdle => "DriverIdle",
            Self::TurnBoundary => "TurnBoundary",
            Self::StepPreparing => "StepPreparing",
            Self::StepRequesting => "StepRequesting",
            Self::StepStreaming => "StepStreaming",
            Self::StepExecuting => "StepExecuting",
            Self::StepSettling => "StepSettling",
        };
        f.write_str(label)
    }
}

/// 洋葱外层监听器。
pub trait Listener: Send + Sync {
    /// 纯观测：全部运行事件（AgentEvent 13 变体）。
    fn on_event(&self, _ctx: &ListenerCtx, _event: &AgentEvent) {}

    /// 步准入瀑布（对齐 onion `pre_step` / dsh `agent/pre-step`）。
    fn pre_step(
        &self,
        _ctx: ListenerCtx,
        input: ClaimedInput,
        next: Next<ClaimedInput, PreStepDecision>,
    ) -> BoxFuture<PreStepDecision> {
        next(input)
    }

    /// 请求装配瀑布（对齐 onion `request` / dsh `agent/request`）：可改写草稿。
    fn request(
        &self,
        _ctx: ListenerCtx,
        draft: RequestPreparation,
        next: Next<RequestPreparation, StepRoute>,
    ) -> BoxFuture<StepRoute> {
        next(draft)
    }

    /// 请求错误瀑布（对齐 onion `request_error` / dsh `agent/request-error`）。
    fn request_error(
        &self,
        _ctx: ListenerCtx,
        error: RequestError,
        next: Next<RequestError, RetryDecision>,
    ) -> BoxFuture<RetryDecision> {
        next(error)
    }

    /// 工具准入瀑布（对齐 onion `tool` / dsh `tools/pre-execute`）。
    fn tool(
        &self,
        _ctx: ListenerCtx,
        call: ToolCall,
        next: Next<ToolCall, ToolAdmission>,
    ) -> BoxFuture<ToolAdmission> {
        next(call)
    }

    /// 工具执行后回调（对齐 onion `tool_post` / dsh `tools/post-execute`）。
    /// 无决策，纯观测/注入。默认空实现，对既有 listener 零影响。
    fn tool_post(&self, _ctx: ListenerCtx, _call: &ToolCall, _result: &ToolResultMessage) -> BoxFuture<()> {
        Box::pin(async {})
    }

    /// 轮收尾检查（对齐 onion `turn_stopping` / dsh `agent/turn-stopping`）：
    /// 串行、无 next()、无决策。
    fn turn_stopping(&self, _ctx: ListenerCtx) -> BoxFuture<()> {
        Box::pin(async {})
    }
}

/// 扇出 `on_event`（异常包含，不阻断发射方）。对齐 onion `fanout_contained`。
pub fn fanout_contained(listeners: &[Arc<dyn Listener>], ctx: &ListenerCtx, event: &AgentEvent) {
    for listener in listeners {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            listener.on_event(ctx, event);
        }));
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
