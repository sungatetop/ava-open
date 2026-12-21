//! # ava-harness
//!
//! 纯 Agent Loop 内核：接收上下文消息 → 请求 LLM → 获得输出 → 调用工具或输出
//! 文本 → 下一轮。Loop 是**纯编排器**——只负责轮次状态机、事件发射、工具执行
//! 编排；不做持久化、不做压缩策略、不做 UI。
//!
//! **零 poll 原则**：循环内没有「有没有新消息」的时机性轮询。排队消息经
//! [`Inbox`] 端口在确定性边界批量取走（step 前 `claim`、轮尾 `drain` 续命、
//! turn 边界 `claim_next_turn`——队列唯一事实源在宿主）；易失投影（系统提醒 /
//! slot 快照）与编排轮输入仍经 `prepare_step` / `prepare_turn` 钩子供给。
//!
//! 核心契约：
//!
//! 1. **上下文更新与请求分离**：单次 LLM 请求期间上下文零变更；变更只发生在
//!    确定性边界——① 轮输入公告与 step 注入（`prepare_turn`/`prepare_step`
//!    钩子供给）；② assistant 消息落定后追加；③ 工具结果落定后追加；④ 工具
//!    批次落定后追加引入工具（`added_tool_names` 解析）与 `prepare_next_turn`
//!    整体上下文替换。
//! 2. **端口化**：LLM 调用（[`LlmStream`]）与工具执行（[`AgentTool`]）均为注入
//!    端口，loop 对 provider 与具体工具零依赖，可全 mock 测试。
//! 3. **错误进流**：模型/传输失败编码为 `stop_reason = Error/Aborted` 的
//!    assistant 消息收尾，loop 主路径不因 provider 错误短路。
//! 4. **terminate 整批一致**：仅当整批工具结果全部 `terminate` 才提前终止 run；
//!    `stop_reason = Length` 时整批工具调用判失败（参数可能残缺）。
//!
//! 主循环时序（三层 driver/turn/step，对齐 dsh）：
//!
//! ```text
//! agent_start
//! └─ driver（turn 边界经 prepare_turn 向宿主取下一轮输入，空即收口）
//!    └─ turn：轮输入公告 → turn_start → [step]* → turn_end →
//!    │   turn_stopping（listener 串行，纯观测）→ prepare_next_turn（换上下文/
//!    │   换模型）→ should_stop_after_turn（true 则 agent_end 退出）→ prepare_turn
//!    └─ step：step_start → 取消检查（keepInbox）→ inbox.claim（只领取）→
//!       pre_step 瀑布（listener 注入/拒绝；终端 = prepare_step 插话，插话
//!       前置）→ commit_inputs 统一公告落盘 → transform_context →
//!       request 瀑布 → 流式请求（请求内不改上下文；错误进流后 request_error
//!       瀑布可判重试，预算 max_retries）→
//!       stop_reason error/aborted → step_end + turn_end + agent_end 退出 →
//!       工具批次（Start 按模型序全部先发射 → preflight/并行执行 →
//!       toolResult 模型序落定）→ 解析 added_tool_names 追加引入工具 →
//!       step_end（finally 语义）
//! ```
//!
//! turn 收口判据：无工具调用为自然收口候选——收口前先 drain 排队消息，非空
//! 则延续同 turn（turn-end extension）；整批 terminate 为显式终局不续命；
//! drain 与轮输入皆空才真正收口。
//!
//! 模块布局：[`message`]/[`context`]/[`config`]/[`hooks`]/[`inbox`]/[`tool`]/[`event`]/[`stream`]
//! 为契约层（类型与端口），[`listener`]/[`waterfall`] 为监听器层（onion 式瀑布：
//! 观测 + 决策统一，`LoopHooks` 双轨过渡为瀑布终端），[`runner`] 为主循环编排，
//! `tools_exec` 为工具批次执行，[`provider_adapter`] 将
//! `ava-providers::Provider` 适配为 [`LlmStream`]。
//! [`reminder`]/[`runtime_context`] 为宿主侧注入源组件（经 `prepare_step` 组合）。

pub mod agents;
pub mod agent_runtime;
pub mod compaction;
pub mod config;
pub mod context;
pub mod error;
pub mod event;
pub mod hooks;
pub mod inbox;

pub mod listener;
pub mod memory;
pub mod mcp;
pub mod message;
pub mod meter;
pub mod provider_adapter;
pub mod reminder;
pub mod runner;
pub mod runtime_context;
pub mod skills;
pub mod stream;
pub mod tool;
pub mod tools;
pub mod transcript;

/// 瀑布组合子（listener 自外向内包裹终端）。
pub mod waterfall;

/// 工具批次执行（preflight + 并行/顺序 + terminate 规则），仅供 runner 编排。
mod tools_exec;

pub use agent_runtime::{
    basic_convert_to_llm, AgentDeps, AgentInput, AgentOutput, AgentRunError, AgentRuntime,
    ConfigOverrides, InboxError, Partition, ProviderResolver, ResolvedModel, StatefulInbox,
    ToolSource, INBOX_CAPACITY,
};
pub use config::{LoopConfig, ToolExecutionMode};
pub use context::AgentContext;
pub use error::LoopError;
pub use event::{event_channel, AgentEvent, EventSink, TurnReason};
pub use hooks::{
    AfterToolCall, AfterToolCallInput, AfterToolCallResult, BeforeToolCall, BeforeToolCallInput,
    BeforeToolCallResult, ConvertToLlm, LoopHooks, NextTurn, PrepareNextTurn, PrepareRequest,
    PrepareStep, PrepareTurn, RequestOverride, RequestPreparation, ResolveAddedTools,
    RunBoundary, RunBoundaryHook, ShouldStopAfterTurn, StepCtx, TransformContext, TurnSnapshot,
    default_convert_to_llm,
};
pub use inbox::Inbox;
pub use listener::{
    ClaimedInput, Listener, ListenerCtx, PreStepDecision, RequestError, RetryDecision, RunStage,
    StepRoute, ToolAdmission, fanout_contained,
};
pub use message::{
    AgentMessage, AssistantMessage, CustomMessage, StopReason, ToolResultMessage, UserMessage,
};
pub use meter::{
    approx_message_tokens, approx_messages_tokens, MeterState, SurfaceEvent, UsageSample,
    estimate_overhead, image_estimate_tokens,
};
pub use tools::IMAGE_TOKEN_ESTIMATE;
pub use provider_adapter::{normalize_events, ProviderLlmStream};
pub use reminder::{
    Reminder, ReminderBus, ReminderKind, ReminderSource, DEFAULT_REMINDER_MAX_BYTES,
};
pub use runner::{run_agent_loop, run_agent_loop_continue, run_agent_loop_resident, RunOutput};
pub use runtime_context::{SlotProjector, SlotSnapshotSource};
pub use stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem, StreamDelta};
pub use tool::{AgentTool, AgentToolResult, ToolFailure, ToolPartial, ToolProgressFn};
pub use transcript::{
    Session, SessionStore, TranscriptBlock, TranscriptContextUsage, TranscriptError,
    TranscriptItem, TranscriptMessage, TranscriptRole, data_dir, next_uuid, read_items,
};
