//! 工具批次执行：落盘公告 → preflight（tool 准入瀑布）→ 并行/顺序执行 → 落定。
//!
//! 不变量（落盘时序对齐 onion，见 runner 模块文档）：
//! - 并行模式三阶段——① `ToolExecutionStart` 按模型序（调用序）全部先发射再
//!   preflight（对齐 onion「ToolCall 先落盘再执行」）；② 放行调用并发执行，
//!   `ToolExecutionEnd` 按完成序发射（执行遥测）；③ toolResult 消息按
//!   assistant 源序（模型序）落定，listener `tool_post` 串行回调在各消息落盘
//!   公告前。顺序模式逐个执行、逐个落定（start/end 严格成对）。
//! - preflight（tool 瀑布终端）按调用序进行：查工具 → 取消检查 →
//!   `before_tool_call`（可阻断/置 terminate）→ 复查取消；listener 瀑布在外层
//!   可改写调用（Allow 后按名重新解析工具实例，参数归一化不变）或拒绝
//!   （`Deny` 合成错误 ToolResult，保持 assistant/toolResult 配对完整）。
//!   阻断/未找到/取消的错误字符串精确保持既有值（e2e 断言依赖）。
//! - 工具级 `execution_mode` 覆写：任一调用声明 sequential 则整批顺序执行。
//! - 整批 terminate 仅当批次非空且**全部**结果 terminate（listener `Deny` 的
//!   `terminate` 透传参与判定，ava 扩展）。
//!
//! 与 pi 的偏离：pi 在取消时中断 preflight/顺序循环，剩余调用不产生任何结果
//! （破坏消息配对）；这里剩余调用一律经 preflight 落定为 abort 错误结果。

use std::sync::Arc;

use ava_providers::{ContentBlock, ToolCall};
use tokio_util::sync::CancellationToken;
use tracing::instrument;

use crate::config::{LoopConfig, ToolExecutionMode};
use crate::context::AgentContext;
use crate::event::{AgentEvent, EventSink};
use crate::hooks::{AfterToolCallInput, BeforeToolCall, BeforeToolCallInput};
use crate::listener::ToolAdmission;
use crate::message::{AgentMessage, AssistantMessage, ToolResultMessage};
use crate::runner::RunStateHandle;
use crate::tool::{AgentTool, AgentToolResult, ToolProgressFn};
use crate::waterfall::{self, BoxFuture};

/// 一次工具批次的执行产物。
pub(crate) struct ExecutedToolBatch {
    /// toolResult 消息（assistant 源序）。
    pub tool_results: Vec<ToolResultMessage>,
    /// 整批一致终止：批次非空且全部 terminate。
    pub terminate: bool,
}

/// 单个调用的落定产物：无论走 preflight 捷径还是真实执行，均归一到此。
struct FinalizedToolCall {
    tool_call: ToolCall,
    result: AgentToolResult,
    is_error: bool,
}

/// preflight 产物：立即落定（未找到/被阻断/已取消）或放行执行。
enum Prepared {
    Immediate(FinalizedToolCall),
    Ready { tool: Arc<dyn AgentTool>, call: ToolCall },
}

/// 执行一批工具调用。批次模式取全局配置，任一工具声明 sequential 时整批降级顺序。
#[instrument(skip_all)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_tool_calls(
    context: &AgentContext,
    assistant_message: Arc<AssistantMessage>,
    tool_calls: Vec<ToolCall>,
    turn: u32,
    step: u32,
    config: &LoopConfig,
    cancel: &CancellationToken,
    emit: &EventSink,
    state: &RunStateHandle,
) -> ExecutedToolBatch {
    let has_sequential = tool_calls.iter().any(|call| {
        context
            .find_tool(&call.name)
            .is_some_and(|tool| tool.execution_mode() == Some(ToolExecutionMode::Sequential))
    });
    if config.tool_execution == ToolExecutionMode::Sequential || has_sequential {
        execute_sequential(
            context, assistant_message, tool_calls, turn, step, config, cancel, emit, state,
        )
        .await
    } else {
        execute_parallel(
            context, assistant_message, tool_calls, turn, step, config, cancel, emit, state,
        )
        .await
    }
}

/// `stop_reason = length`：整批工具调用判失败——输出被 token 上限截断，工具参数
/// 可能残缺，逐个以错误结果落定（未执行，不经 tool 瀑布；tool_post 照常回调）。
pub(crate) async fn fail_truncated_calls(
    tool_calls: Vec<ToolCall>,
    turn: u32,
    step: u32,
    config: &LoopConfig,
    state: &RunStateHandle,
    emit: &EventSink,
) -> ExecutedToolBatch {
    let mut finalized_calls = Vec::with_capacity(tool_calls.len());
    let mut tool_results = Vec::with_capacity(tool_calls.len());
    for tool_call in tool_calls {
        emit_tool_start(turn, step, &tool_call, emit);
        let finalized = FinalizedToolCall {
            result: error_tool_result(
                format!(
                    "Tool call \"{}\" was not executed: the response hit the output token limit, \
                     so its arguments may be truncated. Re-issue the tool call with complete arguments.",
                    tool_call.name
                ),
                false,
            ),
            is_error: true,
            tool_call,
        };
        emit_tool_end(turn, step, &finalized, emit);
        let result_message = tool_result_message(&finalized);
        dispatch_tool_post(&finalized, &result_message, config, state).await;
        emit_tool_result_message(&result_message, emit);
        finalized_calls.push(finalized);
        tool_results.push(result_message);
    }
    ExecutedToolBatch { terminate: false, tool_results }
}

/// 顺序模式：逐个 preflight → 执行 → 落定（start/end 严格成对）。
#[allow(clippy::too_many_arguments)]
async fn execute_sequential(
    context: &AgentContext,
    assistant_message: Arc<AssistantMessage>,
    tool_calls: Vec<ToolCall>,
    turn: u32,
    step: u32,
    config: &LoopConfig,
    cancel: &CancellationToken,
    emit: &EventSink,
    state: &RunStateHandle,
) -> ExecutedToolBatch {
    let mut finalized_calls = Vec::with_capacity(tool_calls.len());
    let mut tool_results = Vec::with_capacity(tool_calls.len());
    for tool_call in tool_calls {
        emit_tool_start(turn, step, &tool_call, emit);
        let finalized = match prepare_tool_call(
            context, &assistant_message, tool_call, config, cancel, state,
        )
        .await
        {
            Prepared::Immediate(finalized) => {
                emit_tool_end(turn, step, &finalized, emit);
                finalized
            }
            Prepared::Ready { tool, call } => {
                execute_and_finalize(assistant_message.clone(), tool, call, turn, step, config, cancel, emit)
                    .await
            }
        };
        let result_message = tool_result_message(&finalized);
        dispatch_tool_post(&finalized, &result_message, config, state).await;
        emit_tool_result_message(&result_message, emit);
        finalized_calls.push(finalized);
        tool_results.push(result_message);
    }
    ExecutedToolBatch { terminate: should_terminate_batch(&finalized_calls), tool_results }
}

/// 并行模式三阶段（落盘时序对齐 onion）：① `ToolExecutionStart` 按模型序全部
/// 先发射；② preflight 按调用序（立即落定者就地发射 End）→ 放行调用并发执行
/// （End 按完成序）；③ toolResult 消息按 assistant 源序（模型序）落定。
#[allow(clippy::too_many_arguments)]
async fn execute_parallel(
    context: &AgentContext,
    assistant_message: Arc<AssistantMessage>,
    tool_calls: Vec<ToolCall>,
    turn: u32,
    step: u32,
    config: &LoopConfig,
    cancel: &CancellationToken,
    emit: &EventSink,
    state: &RunStateHandle,
) -> ExecutedToolBatch {
    // Phase 1：`ToolExecutionStart` 按模型序（调用序）全部先发射（对齐 onion
    // 「ToolCall 先落盘再执行」），随后才进入 preflight。
    for tool_call in &tool_calls {
        emit_tool_start(turn, step, tool_call, emit);
    }

    // preflight 按调用序：立即落定者（未找到/被阻断/已取消）就地发射
    // `ToolExecutionEnd`。
    let mut entries: Vec<Prepared> = Vec::with_capacity(tool_calls.len());
    for tool_call in tool_calls {
        let prepared =
            prepare_tool_call(context, &assistant_message, tool_call, config, cancel, state).await;
        if let Prepared::Immediate(finalized) = &prepared {
            emit_tool_end(turn, step, finalized, emit);
        }
        entries.push(prepared);
    }

    // Phase 2：放行调用并发执行；join_all 保序返回，`ToolExecutionEnd` 由各
    // future 在自身完成时发射（完成序）。
    let futures = entries.into_iter().map(|entry| {
        let assistant = assistant_message.clone();
        async move {
            match entry {
                Prepared::Immediate(finalized) => finalized,
                Prepared::Ready { tool, call } => {
                    execute_and_finalize(assistant, tool, call, turn, step, config, cancel, emit).await
                }
            }
        }
    });
    let finalized_calls: Vec<FinalizedToolCall> = futures_util::future::join_all(futures).await;

    // Phase 3：toolResult 消息按 assistant 源序（模型序）落定；listener
    // `tool_post` 串行回调在各消息落盘公告前（对齐 onion dispatch_tool_post）。
    let mut tool_results = Vec::with_capacity(finalized_calls.len());
    for finalized in &finalized_calls {
        let result_message = tool_result_message(finalized);
        dispatch_tool_post(finalized, &result_message, config, state).await;
        emit_tool_result_message(&result_message, emit);
        tool_results.push(result_message);
    }
    ExecutedToolBatch { terminate: should_terminate_batch(&finalized_calls), tool_results }
}

/// preflight（tool 准入瀑布，对齐 onion `tool` / dsh `tools/pre-execute`）：
/// listener 可改写调用或拒绝（`Deny` 合成错误结果）；终端 = 既有 preflight
/// （查工具 → 取消检查 → `before_tool_call` → 复查取消），输出归一为
/// [`ToolAdmission`]。Allow 后按 `call.name` 重新解析工具实例（支持 listener
/// 改名），再做 `prepare_arguments` 参数归一化（参数兼容 shim，执行前归一）。
async fn prepare_tool_call(
    context: &AgentContext,
    assistant_message: &Arc<AssistantMessage>,
    tool_call: ToolCall,
    config: &LoopConfig,
    cancel: &CancellationToken,
    state: &RunStateHandle,
) -> Prepared {
    // 零开销直连：无 listener 时直接 preflight（终端行为），不经瀑布构造。
    let admission = if config.listeners.is_empty() {
        preflight_terminal(
            context,
            assistant_message,
            tool_call,
            config.hooks.before_tool_call.as_ref(),
            cancel,
        )
        .await
    } else {
        // 瀑布终端须 'static——所需要素以所有权捕获（AgentContext 为浅拷贝克隆）。
        let owned_context = context.clone();
        let owned_assistant = assistant_message.clone();
        let before = config.hooks.before_tool_call.clone();
        let owned_cancel = cancel.clone();
        waterfall::fold(
            &config.listeners,
            state.ctx(),
            tool_call,
            move |call: ToolCall| {
                Box::pin(async move {
                    preflight_terminal(
                        &owned_context,
                        &owned_assistant,
                        call,
                        before.as_ref(),
                        &owned_cancel,
                    )
                    .await
                }) as BoxFuture<ToolAdmission>
            },
            |listener, ctx, call, next| {
                Box::pin(async move { listener.tool(ctx, call, next).await })
            },
        )
        .await
    };
    finish_admission(context, admission)
}

/// 准入产物归一：Allow 按 `call.name` 重新解析工具实例（支持 listener 改名），
/// 再做 `prepare_arguments` 参数归一化（参数兼容 shim，执行前归一）；Deny 合成
/// 错误结果（保持 assistant/toolResult 配对完整）。
fn finish_admission(context: &AgentContext, admission: ToolAdmission) -> Prepared {
    match admission {
        ToolAdmission::Allow { call } => {
            let Some(tool) = context.find_tool(&call.name) else {
                return Prepared::Immediate(FinalizedToolCall {
                    result: error_tool_result(format!("Tool {} not found", call.name), false),
                    is_error: true,
                    tool_call: call,
                });
            };
            let call = ToolCall { arguments: tool.prepare_arguments(call.arguments), ..call };
            Prepared::Ready { tool, call }
        }
        ToolAdmission::Deny { call, reason, terminate } => {
            Prepared::Immediate(FinalizedToolCall {
                result: error_tool_result(reason, terminate),
                is_error: true,
                tool_call: call,
            })
        }
    }
}

/// preflight 终端（tool 瀑布最内层）：既有 preflight 逻辑，输出归一为
/// [`ToolAdmission`]。未找到/取消/阻断的拒绝字符串精确保持既有值（e2e 依赖）。
async fn preflight_terminal(
    context: &AgentContext,
    assistant_message: &Arc<AssistantMessage>,
    tool_call: ToolCall,
    before: Option<&BeforeToolCall>,
    cancel: &CancellationToken,
) -> ToolAdmission {
    if context.find_tool(&tool_call.name).is_none() {
        return ToolAdmission::Deny {
            reason: format!("Tool {} not found", tool_call.name),
            terminate: false,
            call: tool_call,
        };
    }
    if cancel.is_cancelled() {
        return abort_admission(tool_call);
    }
    if let Some(hook) = before {
        let outcome = hook(BeforeToolCallInput {
            assistant_message: assistant_message.clone(),
            tool_call: tool_call.clone(),
        })
        .await;
        if let Some(result) = outcome.filter(|result| result.block) {
            return ToolAdmission::Deny {
                reason: result.reason.unwrap_or_else(|| "Tool execution was blocked".into()),
                terminate: result.terminate,
                call: tool_call,
            };
        }
    }
    if cancel.is_cancelled() {
        return abort_admission(tool_call);
    }
    ToolAdmission::Allow { call: tool_call }
}

/// 取消时的准入拒绝（"Operation aborted"）。
fn abort_admission(tool_call: ToolCall) -> ToolAdmission {
    ToolAdmission::Deny { reason: "Operation aborted".into(), terminate: false, call: tool_call }
}

/// listener `tool_post` 串行回调（toolResult 落盘公告前；对齐 onion
/// `dispatch_tool_post`）。listeners 为空时零开销直接返回。
async fn dispatch_tool_post(
    finalized: &FinalizedToolCall,
    result_message: &ToolResultMessage,
    config: &LoopConfig,
    state: &RunStateHandle,
) {
    if config.listeners.is_empty() {
        return;
    }
    for listener in &config.listeners {
        listener.tool_post(state.ctx(), &finalized.tool_call, result_message).await;
    }
}

/// 执行已放行调用：`Err(ToolFailure)` 归一为错误结果；`after_tool_call` 字段级
/// 覆写；随后发射完成序的 `ToolExecutionEnd`。
#[allow(clippy::too_many_arguments)]
async fn execute_and_finalize(
    assistant_message: Arc<AssistantMessage>,
    tool: Arc<dyn AgentTool>,
    tool_call: ToolCall,
    turn: u32,
    step: u32,
    config: &LoopConfig,
    cancel: &CancellationToken,
    emit: &EventSink,
) -> FinalizedToolCall {
    let call_id = tool_call.id.clone();
    let emit_for_update = emit.clone();
    let update: ToolProgressFn = Arc::new(move |partial| {
        emit_for_update(AgentEvent::ToolExecutionUpdate { tool_call_id: call_id.clone(), partial });
    });
    let executed = tool.execute(&tool_call, cancel, update).await;
    let (mut result, mut is_error) = match executed {
        Ok(result) => (result, false),
        Err(failure) => (AgentToolResult::text(failure.message), true),
    };
    if let Some(hook) = &config.hooks.after_tool_call {
        let outcome = hook(AfterToolCallInput {
            assistant_message,
            tool_call: tool_call.clone(),
            result: result.clone(),
            is_error,
        })
        .await;
        if let Some(overrides) = outcome {
            if let Some(content) = overrides.content {
                result.content = content;
            }
            if let Some(details) = overrides.details {
                result.details = details;
            }
            if let Some(terminate) = overrides.terminate {
                result.terminate = terminate;
            }
            if let Some(e) = overrides.is_error {
                is_error = e;
            }
        }
    }
    let finalized = FinalizedToolCall { tool_call, result, is_error };
    emit_tool_end(turn, step, &finalized, emit);
    finalized
}

/// 文本型错误工具结果（content 即错误说明，给模型看）。
fn error_tool_result(text: String, terminate: bool) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text }],
        details: serde_json::Value::Null,
        terminate,
        added_tool_names: Vec::new(),
    }
}

/// 整批一致终止：批次非空且全部 terminate。
fn should_terminate_batch(finalized_calls: &[FinalizedToolCall]) -> bool {
    !finalized_calls.is_empty() && finalized_calls.iter().all(|finalized| finalized.result.terminate)
}

fn tool_result_message(finalized: &FinalizedToolCall) -> ToolResultMessage {
    ToolResultMessage {
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        content: finalized.result.content.clone(),
        details: finalized.result.details.clone(),
        is_error: finalized.is_error,
        added_tool_names: finalized.result.added_tool_names.clone(),
    }
}

fn emit_tool_start(turn: u32, step: u32, tool_call: &ToolCall, emit: &EventSink) {
    emit(AgentEvent::ToolExecutionStart {
        turn,
        step,
        tool_call_id: tool_call.id.clone(),
        tool_name: tool_call.name.clone(),
        args: tool_call.arguments.clone(),
    });
}

fn emit_tool_end(turn: u32, step: u32, finalized: &FinalizedToolCall, emit: &EventSink) {
    emit(AgentEvent::ToolExecutionEnd {
        turn,
        step,
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        result: finalized.result.clone(),
        is_error: finalized.is_error,
    });
}

/// toolResult 消息的 `message_start + message_end` 事件对。
fn emit_tool_result_message(message: &ToolResultMessage, emit: &EventSink) {
    let message = AgentMessage::ToolResult(message.clone());
    emit(AgentEvent::MessageStart { message: message.clone() });
    emit(AgentEvent::MessageEnd { message });
}
