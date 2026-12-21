//! 主循环编排（纯编排器，零 poll：注入全部由宿主经钩子在确定性边界供给）。
//!
//! 不变量：
//! - 上下文变更只发生在确定性边界——轮输入公告（`prepare_turn` 供给）、step
//!   注入公告（`prepare_step` 供给，插话面向 step：steering / 后台任务提醒 /
//!   系统提醒由宿主组合）、assistant 消息落定后追加、工具结果落定后追加、
//!   工具批次落定后追加引入工具（`added_tool_names` 解析）与 `prepare_next_turn`
//!   整体上下文替换；单次 LLM 请求期间上下文零变更。
//! - 错误进流：`stop_reason = Error/Aborted` 的 assistant 消息直接触发
//!   `step_end + turn_end + agent_end` 收尾，主路径不因 provider 错误短路。
//! - 单层轮进循环（turn 内以 step 推进，工具续轮共享 step 层）：每步顺序固定：
//!   `step_start` → 取消检查（keepInbox：检查点之后才消费队列）→ `inbox.claim`
//!   （领取不落盘）→ `pre_step` 瀑布（listener 注入/改写批次；终端 =
//!   `prepare_step` 钩子插话，插话置于批次前）→ commit_inputs 统一公告落盘
//!   （对齐 onion：取消安全点后、请求前）→ `transform_context`（策略端口：
//!   压缩管线挂确定性 preStep 边界，对齐 dsh pre-step 压缩 waterfall）→
//!   `request` 瀑布（`prepare_request` 钩子为终端：模型解析与请求上下文
//!   登记/刷新收拢于此，对齐 dsh prepareRequest）→ 请求（错误进流后
//!   `request_error` 瀑布可判重试，预算 `max_retries`）。
//! - 消息/事件落盘时机对齐 onion（session.append 三路序）：宿主 sink（durable
//!   落盘）先行、listener `on_event` 扇出随后（wrapped sink，异常包含）；工具
//!   批次三阶段——`ToolExecutionStart` 按模型序全部先发射再执行（阶段一，
//!   对齐 onion「ToolCall 先落盘再执行」）、放行调用并发执行（阶段二）、
//!   toolResult 按模型序提交且 listener `tool_post` 串行回调在落盘公告前
//!   （阶段三）；assistant 流式期间仅 `MessageUpdate`（live），流结束落定才
//!   `MessageEnd` + 追加上下文（durable）。
//! - step 事件实序对齐 dsh：`step_start` 在注入公告前发射，`step_end` 在
//!   工具批次落定后发射（finally 语义——错误/取消步同样发射）。
//! - 排队消息（[`crate::inbox::Inbox`] 端口，双分区 D-021）：每 step 在取消
//!   检查之后 `claim` 取走 next-step 批次（取消不消费，keepInbox 语义，
//!   D-022「检查点之后消费」）；轮尾自然收口前 `drain` 采样——非空则延续同
//!   turn（turn-end extension，对齐 dsh `turnEnds && nextStep 非空` 续步）；
//!   turn 边界 `claim_next_turn` 取一条开新轮（D-019）。易失投影不经本端口
//!   （仍走 `prepare_step`），drain 只取已排队消息。
//! - 收口判据：无工具调用为自然收口候选——收口前先 drain，非空延续、空才
//!   收口；整批 terminate 为显式终局不续命；Error/Aborted 收尾不消费队列。
//! - turn 边界每 turn 一次（仅自然收口路径）：`turn_end` → listener
//!   `turn_stopping` 串行回调（对齐 onion dispatch_turn_stopping；阶段2 无注入
//!   面，纯观测窗口）→ `prepare_next_turn`（换上下文/换模型）→
//!   `should_stop_after_turn` → 轮输入供给（inbox `claim_next_turn` 优先，无
//!   端口或空时回退 `prepare_turn`；返回空即 run 收口；编排控制「何时跑」，
//!   循环不自问队列）。
//! - 步上限：`max_tool_steps` 为生效步上限（宿主装配时算好——goal 续轮
//!   闸门等策略由宿主与基础上限合成，内核不感知 goal）；仅有工具调用的
//!   步计数，达上限即停（优先于插话续步）。
//!
//! 取消检查点：请求前（合成 `Aborted` 消息收尾）、流式中（协作式，错误进流）、
//! 工具批次后（取消优先于轮间钩子）；取消守卫：被取消的 run 不调用
//! `prepare_turn`（条目保留在宿主队列，keepInbox 语义）。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tracing::instrument;

use ava_providers::{ContentBlock, InputContentBlock, ReasoningEffort, Usage};

use crate::config::LoopConfig;
use crate::context::AgentContext;
use crate::error::LoopError;
use crate::event::{AgentEvent, EventSink, TurnReason};
use crate::hooks::{LoopHooks, RequestPreparation, RunBoundary, StepCtx, TurnSnapshot};
use crate::listener::{
    ClaimedInput, ListenerCtx, PreStepDecision, RequestError, RetryDecision, RunStage, StepRoute,
    fanout_contained,
};
use crate::message::{AgentMessage, AssistantMessage, StopReason, ToolResultMessage};
use crate::stream::{LlmRequestContext, LlmStream, LlmStreamItem, StreamDelta};
use crate::tools_exec;
use crate::waterfall::{self, BoxFuture};

/// run 输出：本 run 新增消息 + 收口原因。
#[derive(Debug)]
pub struct RunOutput {
    pub messages: Vec<AgentMessage>,
    pub reason: TurnReason,
}

/// 运行状态快照：drive 循环随边界推进（stage/turn/step/model），wrapped sink
/// 扇出与瀑布 dispatch 共用同一视图（对齐 onion `Machine::snapshot()`）。
#[derive(Debug)]
struct RunState {
    stage: RunStage,
    turn: u32,
    step: u32,
    model: String,
}

/// 共享句柄：runner 持有并随边界更新；dispatch 点与 wrapped sink 经
/// [`RunStateHandle::ctx`] 读取发射/调用时刻的快照。
#[derive(Clone)]
pub(crate) struct RunStateHandle(Arc<Mutex<RunState>>);

impl RunStateHandle {
    fn new(model: impl Into<String>) -> Self {
        Self(Arc::new(Mutex::new(RunState {
            stage: RunStage::TurnBoundary,
            turn: 0,
            step: 0,
            model: model.into(),
        })))
    }

    /// 当前快照的监听器上下文（state 为 [`RunStage`] 的 Display 字符串）。
    pub(crate) fn ctx(&self) -> ListenerCtx {
        let state = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        ListenerCtx::new(state.stage.to_string(), state.turn, state.step, state.model.clone())
    }

    fn set_stage(&self, stage: RunStage) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).stage = stage;
    }

    fn set_turn(&self, turn: u32) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).turn = turn;
    }

    fn set_step(&self, step: u32) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).step = step;
    }

    fn set_model(&self, model: impl Into<String>) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).model = model.into();
    }
}

/// 装配运行期状态与扇出 sink：listeners 非空时把宿主 emit 包一层——宿主
/// 落盘先行（对齐 onion「durable → listener 扇出」序），随后 `on_event`
/// 异常包含扇出（ctx 为发射时刻的阶段快照）。listeners 为空 = 零开销直连。
fn wire_loop(config: &LoopConfig, emit: EventSink) -> (RunStateHandle, EventSink) {
    let state = RunStateHandle::new(config.model.clone());
    let wired = if config.listeners.is_empty() {
        emit
    } else {
        let listeners = config.listeners.clone();
        let state_for_sink = state.clone();
        Arc::new(move |event: AgentEvent| {
            emit(event.clone());
            let ctx = state_for_sink.ctx();
            fanout_contained(&listeners, &ctx, &event);
        })
    };
    (state, wired)
}

/// 新 prompt 启动：prompts 作为首轮输入（turn 边界公告落盘），驱动循环发射
/// 完整事件序列。
#[instrument(skip_all, fields(model = %config.model))]
pub async fn run_agent_loop(
    prompts: Vec<AgentMessage>,
    context: &mut AgentContext,
    config: &LoopConfig,
    cancel: &CancellationToken,
    stream: Arc<dyn LlmStream>,
    emit: EventSink,
) -> Result<RunOutput, LoopError> {
    let (state, emit) = wire_loop(config, emit);
    let mut new_messages = Vec::new();
    emit(AgentEvent::AgentStart);
    let reason =
        drive(context, &mut new_messages, prompts, config, cancel, &stream, &emit, &state, false).await;
    Ok(RunOutput { messages: new_messages, reason })
}

/// 从现有上下文续跑（重试/工具结果注入后），末条消息不得为 assistant。
#[instrument(skip_all, fields(model = %config.model))]
pub async fn run_agent_loop_continue(
    context: &mut AgentContext,
    config: &LoopConfig,
    cancel: &CancellationToken,
    stream: Arc<dyn LlmStream>,
    emit: EventSink,
) -> Result<RunOutput, LoopError> {
    match context.messages.last() {
        None => return Err(LoopError::InvalidContinue("no messages in context")),
        Some(AgentMessage::Assistant(_)) => {
            return Err(LoopError::InvalidContinue("last message is assistant"))
        }
        Some(_) => {}
    }

    let (state, emit) = wire_loop(config, emit);
    let mut new_messages: Vec<AgentMessage> = Vec::new();
    emit(AgentEvent::AgentStart);
    let reason =
        drive(context, &mut new_messages, Vec::new(), config, cancel, &stream, &emit, &state, false)
            .await;
    Ok(RunOutput { messages: new_messages, reason })
}

/// 常驻驱动：与 [`run_agent_loop`] 同构，但 inbox 空时不收口，挂起等待下一次
/// 投递/唤醒（`followup`/`steer`/`inject`）自动续轮/续步，直至取消。对齐 dsh
/// `ReactLoopAgent` / onion `Kernel::run`——driver 常驻，`run_agent_loop_continue`
/// 由此不再必要（续跑经 inbox 端口自动发生）。
#[instrument(skip_all, fields(model = %config.model))]
pub async fn run_agent_loop_resident(
    prompts: Vec<AgentMessage>,
    context: &mut AgentContext,
    config: &LoopConfig,
    cancel: &CancellationToken,
    stream: Arc<dyn LlmStream>,
    emit: EventSink,
) -> Result<RunOutput, LoopError> {
    let (state, emit) = wire_loop(config, emit);
    let mut new_messages = Vec::new();
    emit(AgentEvent::AgentStart);
    let reason =
        drive(context, &mut new_messages, prompts, config, cancel, &stream, &emit, &state, true)
            .await;
    Ok(RunOutput { messages: new_messages, reason })
}

/// 驱动循环（三层：driver / turn / step，对齐 dsh agent.ts 的 turn/preStep）。
///
/// - `initial_input` 为首轮输入（turn 边界公告落盘）；后续轮输入经
///   inbox `claim_next_turn`（D-019 一条一轮）或 `prepare_turn` 钩子由宿主
///   供给，返回空即 run 收口（编排控制「何时跑」，循环不自问队列）；
/// - turn 收口判据：step 已收口且轮尾 `drain` 为空才收口——drain 非空则
///   延续同 turn（turn-end extension）；整批 terminate 不续命；
/// - turn 边界：`turn_end` → `prepare_next_turn` → `should_stop_after_turn` →
///   轮输入供给（取消时不拉新工作，条目保留在宿主队列）；
/// - 步上限语义不变：仅工具步计数，达上限即停（优先于插话续步）。
///
/// 返回收口原因（TurnReason）：编排据此决策续跑。
#[allow(clippy::too_many_arguments)]
async fn drive(
    context: &mut AgentContext,
    new_messages: &mut Vec<AgentMessage>,
    initial_input: Vec<AgentMessage>,
    config: &LoopConfig,
    cancel: &CancellationToken,
    stream: &Arc<dyn LlmStream>,
    emit: &EventSink,
    state: &RunStateHandle,
    resident: bool,
) -> TurnReason {
    let mut model = config.model.clone();
    let mut turn_no: u32 = 0;
    let mut tool_step_count: u32 = 0;
    // 待公告的下一轮输入：首轮为 `initial_input`，其后由 `prepare_turn` 供给；
    // turn 边界消费（`std::mem::take`），空即收口。
    let mut pending_input: Vec<AgentMessage> = initial_input;
    // resident 模式：是否已发过 per-cycle `AgentEnd`（空闲边界），避免取消
    // 收口时与尾部最终终态重复。
    let mut resident_ended = false;

    'driver: loop {
        turn_no += 1;
        state.set_turn(turn_no);
        // 轮输入公告（turn 边界）：首轮 prompts / prepare_turn 供给的 follow-up
        // 等先落位进 context，再发 TurnStart——事件流顺序成立（TurnStart 时本
        // 轮输入已就位）；step 内仅剩 step 级注入（prepare_step，宿主供给）。
        for message in std::mem::take(&mut pending_input) {
            announce_and_push(context, new_messages, message, emit);
        }
        emit(AgentEvent::TurnStart { turn: turn_no });
        let mut step_no: u32 = 0;
        // turn body：带值 break 携带收口步产物（turn 边界钩子快照用）。
        let (concluded_assistant, concluded_tool_results) = loop {
            step_no += 1;
            state.set_step(step_no);
            state.set_stage(RunStage::StepPreparing);
            emit(AgentEvent::StepStart { turn: turn_no, step: step_no });

            // 取消检查点（请求前）：合成 `Aborted` 消息收尾，与错误进流同路径。
            if cancel.is_cancelled() {
                let aborted = AssistantMessage {
                    stop_reason: StopReason::Aborted,
                    error_message: Some("aborted before request".into()),
                    ..AssistantMessage::empty(model.to_string())
                };
                emit(AgentEvent::MessageStart {
                    message: AgentMessage::Assistant(aborted.clone()),
                });
                emit(AgentEvent::MessageEnd {
                    message: AgentMessage::Assistant(aborted.clone()),
                });
                context
                    .messages
                    .push(AgentMessage::Assistant(aborted.clone()));
                new_messages.push(AgentMessage::Assistant(aborted));
                emit(AgentEvent::StepEnd { turn: turn_no, step: step_no, usage: Usage::default() });
                finish_with(new_messages, turn_no, TurnReason::Aborted, emit, &config.hooks).await;
                return TurnReason::Aborted;
            }

            // 排队消息领取（D-022：检查点之后）：只领取不公告；公告统一在
            // pre_step 瀑布判定后的 commit_inputs（对齐 onion：取消安全点后、
            // 请求前统一落盘）。取消路径不经过此处（消息保留宿主队列）。
            let claimed: Vec<AgentMessage> = match &config.hooks.inbox {
                Some(inbox) => inbox.claim().await,
                None => Vec::new(),
            };

            // pre_step 瀑布（listener 注入/改写批次或拒绝本步，对齐 onion
            // dispatch_pre_step）：终端 = `prepare_step` 钩子——插话置于批次前
            // （保持既有公告序），`next_seq` 为当前全史长度（注入消息经
            // announce_and_push 紧随连续 append，宿主 slot replace 语义的登记
            // 基准成立）。
            let step_ctx =
                StepCtx { next_seq: context.messages.len() as u64, turn: turn_no, step: step_no };
            let prepare = config.hooks.prepare_step.clone();
            let decision = waterfall::fold(
                &config.listeners,
                state.ctx(),
                ClaimedInput {
                    turn: turn_no,
                    step: step_no,
                    next_seq: step_ctx.next_seq,
                    messages: claimed,
                },
                move |input: ClaimedInput| {
                    Box::pin(async move {
                        let mut messages = match &prepare {
                            Some(hook) => hook(step_ctx).await,
                            None => Vec::new(),
                        };
                        // 插话前置：先插话后领取批次（既有公告序，e2e 依赖）。
                        messages.extend(input.messages);
                        PreStepDecision::Enter { messages }
                    }) as BoxFuture<PreStepDecision>
                },
                |listener, ctx, input, next| {
                    Box::pin(async move { listener.pre_step(ctx, input, next).await })
                },
            )
            .await;
            let step_messages = match decision {
                PreStepDecision::Enter { messages } => messages,
                PreStepDecision::Reject { reason } => {
                    // 拒绝本步：领取的消息保持移除（持久取消），以 Aborted 收口
                    // （阶段2 复用既有终态变体——server sink 对 TurnReason 穷尽
                    // match，专用变体待阶段3 评估）。
                    tracing::debug!(turn = turn_no, step = step_no, %reason, "pre_step rejected");
                    emit(AgentEvent::StepEnd {
                        turn: turn_no,
                        step: step_no,
                        usage: Usage::default(),
                    });
                    finish_with(new_messages, turn_no, TurnReason::Aborted, emit, &config.hooks).await;
                    return TurnReason::Aborted;
                }
            };
            // commit_inputs：统一公告落盘（对齐 onion session.append 三路序：
            // 宿主 sink durable 先行、listener on_event 扇出随后）。
            for message in step_messages {
                announce_and_push(context, new_messages, message, emit);
            }

            // 请求装配（StepRequesting）：请求前上下文变换（transform_context
            // 策略端口）——压缩管线在请求准备之前执行，看到的是本次请求的最终
            // 全史（对齐 dsh pre-step 压缩 waterfall 挂载点）；此后单次请求期间
            // 视图不再变更（上下文零变更不变量的视图面）。
            state.set_stage(RunStage::StepRequesting);
            let agent_messages = match &config.hooks.transform_context {
                Some(transform) => (transform)(context.messages.clone()).await,
                None => context.messages.clone(),
            };

            // 流式请求（请求级重试：错误进流后 `request_error` 瀑布可判重试，
            // 预算 `max_retries`，对齐 onion `request_with_retry`；取消不重试，
            // 中间失败尝试不落定进上下文，仅终局消息追加）。
            let mut retries: u32 = 0;
            let settled = loop {
                let attempt = request_assistant(
                    context, &agent_messages, &mut model, config, cancel, stream, emit, state,
                )
                .await;
                if attempt.stop_reason != StopReason::Error
                    || cancel.is_cancelled()
                    || retries >= config.max_retries
                {
                    break attempt;
                }
                let error = RequestError {
                    message: attempt.error_message.clone().unwrap_or_default(),
                    cancelled: cancel.is_cancelled(),
                };
                let decision = waterfall::fold(
                    &config.listeners,
                    state.ctx(),
                    error,
                    |_: RequestError| {
                        Box::pin(async { RetryDecision::Abort }) as BoxFuture<RetryDecision>
                    },
                    |listener, ctx, error, next| {
                        Box::pin(async move { listener.request_error(ctx, error, next).await })
                    },
                )
                .await;
                match decision {
                    RetryDecision::Retry { delay_ms } => {
                        retries += 1;
                        // 可取消退避等待（取消优先收口，不消耗预算）。
                        if delay_ms > 0 {
                            tokio::select! {
                                _ = cancel.cancelled() => break attempt,
                                _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                            }
                        }
                    }
                    RetryDecision::Abort => break attempt,
                }
            };
            // assistant 落定即追加进上下文与 new_messages（流结束落 durable 后）。
            context.messages.push(AgentMessage::Assistant(settled.clone()));
            new_messages.push(AgentMessage::Assistant(settled.clone()));
            let assistant = Arc::new(settled);
            let tool_calls = assistant.tool_calls();

            // 工具批次（StepExecuting）：length 截断整批判失败（参数可能残缺）；
            // 否则 preflight（tool 瀑布）+ 执行。
            state.set_stage(RunStage::StepExecuting);
            let mut batch_terminate = false;
            let tool_results: Vec<ToolResultMessage> = if tool_calls.is_empty() {
                Vec::new()
            } else if assistant.stop_reason == StopReason::Length {
                tools_exec::fail_truncated_calls(tool_calls, turn_no, step_no, config, state, emit)
                    .await
                    .tool_results
            } else {
                let batch = tools_exec::execute_tool_calls(
                    context,
                    assistant.clone(),
                    tool_calls,
                    turn_no,
                    step_no,
                    config,
                    cancel,
                    emit,
                    state,
                )
                .await;
                batch_terminate = batch.terminate;
                batch.tool_results
            };
            for tool_result in &tool_results {
                let message = AgentMessage::ToolResult(tool_result.clone());
                context.messages.push(message.clone());
                new_messages.push(message);
            }
            // 工具批次落定后追加引入工具（added_tool_names；上下文变更
            // 第四边界）：经宿主解析为实例，
            // 对现有工具集按名去重，未知名由宿主忽略。
            let introduced: Vec<String> = tool_results
                .iter()
                .flat_map(|result| result.added_tool_names.iter().cloned())
                .collect();
            if !introduced.is_empty() {
                if let Some(resolve) = &config.hooks.resolve_added_tools {
                    let mut existing: std::collections::HashSet<String> =
                        context.tools.iter().map(|t| t.definition().name).collect();
                    for tool in resolve(&introduced) {
                        if existing.insert(tool.definition().name) {
                            context.tools.push(tool);
                        }
                    }
                }
            }
            // step_end（对齐 dsh finally 语义：工具批次落定后发射）。
            state.set_stage(RunStage::StepSettling);
            emit(AgentEvent::StepEnd {
                turn: turn_no,
                step: step_no,
                usage: assistant.usage.clone(),
            });

            // 错误进流收尾：Error/Aborted 直接结束（不再走轮间钩子与插话）。
            if matches!(
                assistant.stop_reason,
                StopReason::Error | StopReason::Aborted
            ) {
                let reason = if assistant.stop_reason == StopReason::Aborted {
                    TurnReason::Aborted
                } else {
                    TurnReason::Error
                };
                finish_with(new_messages, turn_no, reason, emit, &config.hooks).await;
                return reason;
            }
            let had_tools = !tool_results.is_empty();
            if had_tools {
                tool_step_count += 1;
            }
            let step_concluded = !had_tools || batch_terminate;

            // 步上限：生效值由宿主装配时算好（goal 续轮闸门等策略不进内核）；
            // 仅有工具调用的步计数；达上限即停（优先于插话续步）。
            if config
                .max_tool_steps
                .is_some_and(|max_steps| tool_step_count >= max_steps)
            {
                finish_with(new_messages, turn_no, TurnReason::LimitReached, emit, &config.hooks).await;
                return TurnReason::LimitReached;
            }

            // 批次后取消检查点：取消优先于轮间钩子。
            if had_tools && cancel.is_cancelled() {
                finish_with(new_messages, turn_no, TurnReason::Aborted, emit, &config.hooks).await;
                return TurnReason::Aborted;
            }

            if step_concluded {
                // 轮尾续命（turn-end extension，对齐 dsh `turnEnds && nextStep
                // 非空` 续步）：自然收口候选在收口前 drain 排队消息——非空则
                // 延续同 turn 下一 step；整批 terminate 为显式终局不续命；
                // 收口竞态窗口内取消同样不消费（keepInbox）。
                let mut drained: Vec<AgentMessage> = Vec::new();
                if !batch_terminate && !cancel.is_cancelled() {
                    if let Some(inbox) = &config.hooks.inbox {
                        drained = inbox.drain().await;
                    }
                }
                if drained.is_empty() {
                    // turn 收口：无排队消息可续（本应停止后宿主仍有注入时，
                    // 经 turn 边界 inbox `claim_next_turn` / `prepare_turn`
                    // 作为新轮输入供给）。
                    emit(AgentEvent::TurnEnd { turn: turn_no, reason: TurnReason::Completed });
                    break (assistant.clone(), tool_results);
                }
                for message in drained {
                    announce_and_push(context, new_messages, message, emit);
                }
                // 续命 → 同 turn 下一 step（drained 消息已落位，随下次请求
                // 进入模型）。
            }
            // 未收口（工具续步）→ 同 turn 下一 step（插话经 prepare_step 在
            // 每步之前注入）。
        };

        // turn 边界（TurnBoundary）：listener `turn_stopping` 串行回调（对齐
        // onion dispatch_turn_stopping；阶段2 无注入面，纯观测窗口）→ 轮间钩子。
        // listeners 为空时零开销跳过。
        state.set_stage(RunStage::TurnBoundary);
        if !config.listeners.is_empty() {
            for listener in &config.listeners {
                listener.turn_stopping(state.ctx()).await;
            }
        }

        // turn 边界钩子（每 turn 一次）：prepare_next_turn（整体换上下文/换模型）
        // → should_stop_after_turn。快照仅在钩子注册时构建（clone 上下文与新消息）。
        if config.hooks.prepare_next_turn.is_some()
            || config.hooks.should_stop_after_turn.is_some()
        {
            let snapshot = TurnSnapshot {
                assistant_message: concluded_assistant,
                tool_results: concluded_tool_results,
                context: context.clone(),
                new_messages: new_messages.clone(),
            };
            if let Some(hook) = &config.hooks.prepare_next_turn {
                if let Some(next) = hook(snapshot.clone()).await {
                    if let Some(ctx) = next.context {
                        // currentContext = nextTurnSnapshot.context ?? currentContext。
                        *context = ctx;
                    }
                    if let Some(next_model) = next.model {
                        model = next_model.clone();
                        state.set_model(next_model);
                    }
                }
            }
            if let Some(hook) = &config.hooks.should_stop_after_turn {
                if hook(snapshot).await {
                    emit_agent_end(new_messages, TurnReason::Completed, emit, &config.hooks).await;
                    return TurnReason::Completed;
                }
            }
        }

        // 轮输入供给（编排控制：宿主决定「何时跑」，空即 run 收口）。
        // 取消守卫：取消命中自然停止判定的竞态窗口（末步无工具调用）时不得
        // 拉新工作——条目保留在宿主队列（keepInbox 语义）。
        if !cancel.is_cancelled() {
            // next-turn 分区优先（D-019：一条排队消息即一轮）。
            if let Some(inbox) = &config.hooks.inbox {
                pending_input = inbox.claim_next_turn().await;
            }
            // 无端口或分区空时回退 prepare_turn 钩子（编排供给的非队列轮输入）。
            if pending_input.is_empty() {
                if let Some(hook) = &config.hooks.prepare_turn {
                    pending_input = hook().await;
                }
            }
        }
        if pending_input.is_empty() && resident {
            // 常驻驱动：inbox 空 → 先发 `AgentEnd` 作为一次 run 边界（对齐
            // session_run 每 run 一终态：一次「唤醒→消费→空闲」= 一个 run，
            // RunSink 据此发 `run_end`），再挂起等待下一次投递/唤醒（对齐 dsh
            // `ReactLoopAgent`——driver 不散场，`followup`/`steer` 唤醒自动
            // 续轮/续步）。`wait_idle` 与取消同时等待：取消优先收口。
            emit_agent_end(new_messages, TurnReason::Completed, emit, &config.hooks).await;
            resident_ended = true;
            state.set_stage(RunStage::DriverIdle);
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = async {
                    if let Some(inbox) = &config.hooks.inbox {
                        inbox.wait_idle().await;
                    }
                } => {}
            }
            if cancel.is_cancelled() {
                break 'driver;
            }
            // 唤醒后重新领取轮输入：wait 期间到达的 next-turn 在此取走开启
            // 新轮；空 = 虚假唤醒（steering 走 step 级 claim / 默认空实现），
            // 收口防忙转。不能用 has_pending 只判定不取走——否则 loop 回顶
            // 时 pending_input 仍是循环底部 claim 的空值，下轮以空 opening
            // 发请求（唤醒缺口）。
            if let Some(inbox) = &config.hooks.inbox {
                pending_input = inbox.claim_next_turn().await;
            }
            if pending_input.is_empty() {
                break 'driver;
            }
        } else if pending_input.is_empty() {
            break 'driver;
        }
    }

    // 非 resident（单次 run）恒发最终 AgentEnd；resident 仅当未走空闲边界
    // （首轮即收口 / 立即取消）时补发，避免与 per-cycle AgentEnd 重复。
    if !resident_ended {
        emit_agent_end(new_messages, TurnReason::Completed, emit, &config.hooks).await;
    }
    TurnReason::Completed
}

/// AgentEnd 发射 + run 边界回调：发射终态事件后，宿主 `on_run_boundary`
/// 在 driver 挂起/散场前执行 per-run 清理（busy 清位、自愈、记忆触发、
/// force 投递等）。所有 AgentEnd 发射点经此统一接线。
async fn emit_agent_end(
    new_messages: &[AgentMessage],
    reason: TurnReason,
    emit: &EventSink,
    hooks: &LoopHooks,
) {
    emit(AgentEvent::AgentEnd { messages: new_messages.to_vec(), reason });
    if let Some(hook) = &hooks.on_run_boundary {
        hook(RunBoundary { reason }).await;
    }
}

/// 收尾辅助（TurnEnd + AgentEnd 组合，机械去重）：错误/取消/达限路径经此
/// 收尾——TurnEnd 携带本 turn 收口原因，AgentEnd 携带 run 终态原因与全程
/// 新增消息（对齐 dsh `turn/end` + cc `result` 成对语义）。
async fn finish_with(
    new_messages: &[AgentMessage],
    turn: u32,
    reason: TurnReason,
    emit: &EventSink,
    hooks: &LoopHooks,
) {
    emit(AgentEvent::TurnEnd { turn, reason });
    emit_agent_end(new_messages, reason, emit, hooks).await;
}

/// 注入一条消息：公告（`message_start/message_end`）+ 落盘（context 与 new_messages）。
fn announce_and_push(
    context: &mut AgentContext,
    new_messages: &mut Vec<AgentMessage>,
    message: AgentMessage,
    emit: &EventSink,
) {
    emit(AgentEvent::MessageStart {
        message: message.clone(),
    });
    emit(AgentEvent::MessageEnd {
        message: message.clone(),
    });
    context.messages.push(message.clone());
    new_messages.push(message);
}

/// 消息是否携带图片块（用户附件图片 / 工具结果截图；对齐 dsh 仅这两类消息
/// 允许放置图片的约定，assistant 输出不产生图片块）。
fn message_has_image(message: &AgentMessage) -> bool {
    match message {
        AgentMessage::User(user) => user
            .content
            .iter()
            .any(|b| matches!(b, InputContentBlock::Image { .. })),
        AgentMessage::ToolResult(result) => result
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. })),
        _ => false,
    }
}

/// 请求装配与流式请求（对齐 dsh prepareRequest → buildRequest 职责收拢）：
/// ① `request` 瀑布（对齐 onion dispatch_request）——listener 可改写请求草稿
/// （仅本请求生效），终端 = 请求准备钩子（每请求一次暴露请求要素：模型/供应商
/// 解析、request/context 登记、压缩影子请求前缀刷新均为宿主职责），返回
/// [`RequestOverride`] 字段级覆写——模型覆写经 override_slot 写回循环并同步
/// [`RunStateHandle`]（sticky）；system_prompt/tool_definitions 覆写应用于本
/// 请求草稿（不回写上下文，预期工具面收缩/过滤）；② convert_to_llm（必需
/// 钩子，输入为调用方在 preStep 边界经 transform_context 得到的请求视图）→
/// 切 `StepStreaming` 阶段后流式请求。落定 assistant 由调用方追加进上下文
/// （重试语义：中间失败尝试不落定）。
#[allow(clippy::too_many_arguments)]
async fn request_assistant(
    context: &AgentContext,
    agent_messages: &[AgentMessage],
    model: &mut String,
    config: &LoopConfig,
    cancel: &CancellationToken,
    stream: &Arc<dyn LlmStream>,
    emit: &EventSink,
    state: &RunStateHandle,
) -> AssistantMessage {
    // 视觉门控（对齐 dsh `UNSUPPORTED_CONTENT` fail-loud）：非视觉模型的请求
    // 视图含图片块（用户附件图片 / 工具结果截图，覆盖历史与压缩后投影）时
    // 直接错误收尾，不发请求——错误经 `error_message` 进流呈现用户气泡，与
    // provider 错误同通道。
    if !config.vision && agent_messages.iter().any(message_has_image) {
        let blocked = AssistantMessage::error(
            model.clone(),
            format!(
                "当前模型 {model} 不支持图片输入（非视觉模型）：请更换视觉模型，或移除对话中的图片后重试"
            ),
            /*aborted*/ false,
        );
        emit(AgentEvent::MessageStart {
            message: AgentMessage::Assistant(AssistantMessage::empty(model.clone())),
        });
        emit(AgentEvent::MessageEnd { message: AgentMessage::Assistant(blocked.clone()) });
        return blocked;
    }
    // request 瀑布：listeners[0] 最外层（可改写草稿），终端 = prepare_request
    // 钩子。终端须 'static——覆写经 override_slot 中转，fold 后写回；模型
    // sticky 写回循环，参数面仅本请求生效（槽驱动，槽值稳定期间每请求持续
    // 产出，等效 sticky-until-change）。
    #[derive(Default)]
    struct Overrides {
        model: Option<String>,
        temperature: Option<f32>,
        reasoning_effort: Option<ReasoningEffort>,
        max_tokens: Option<u32>,
    }
    let override_slot: Arc<Mutex<Overrides>> = Arc::new(Mutex::new(Overrides::default()));
    let hook = config.hooks.prepare_request.clone();
    let slot_for_terminal = override_slot.clone();
    let route = waterfall::fold(
        &config.listeners,
        state.ctx(),
        RequestPreparation {
            model: model.clone(),
            system_prompt: context.system_prompt.clone(),
            tool_definitions: context.tool_definitions(),
        },
        move |mut draft: RequestPreparation| {
            let slot = slot_for_terminal;
            Box::pin(async move {
                if let Some(prepare) = &hook {
                    if let Some(resolved) = prepare(draft.clone()).await {
                        // 模型覆写 sticky（写回循环，fold 后落 slot）；其余字段
                        // 仅本请求草稿生效（不回写上下文）。
                        if let Some(ov_model) = &resolved.model {
                            draft.model = ov_model.clone();
                            slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
                                .model = Some(ov_model.clone());
                        }
                        if let Some(system_prompt) = &resolved.system_prompt {
                            draft.system_prompt = Some(system_prompt.clone());
                        }
                        if let Some(tool_definitions) = &resolved.tool_definitions {
                            draft.tool_definitions = tool_definitions.clone();
                        }
                        // 参数面经 slot 中转（partial-merge：仅非 None 字段写入）。
                        let mut params =
                            slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if resolved.temperature.is_some() {
                            params.temperature = resolved.temperature;
                        }
                        if resolved.reasoning_effort.is_some() {
                            params.reasoning_effort = resolved.reasoning_effort;
                        }
                        if resolved.max_tokens.is_some() {
                            params.max_tokens = resolved.max_tokens;
                        }
                    }
                }
                StepRoute { draft }
            }) as BoxFuture<StepRoute>
        },
        |listener, ctx, draft, next| {
            Box::pin(async move { listener.request(ctx, draft, next).await })
        },
    )
    .await;
    // 覆写出参在作用域块内读取并随块结束释放 guard（MutexGuard 非 Send，
    // 须在 await 前脱离借用以保持 future Send）。
    let (ov_max_tokens, ov_temperature, ov_reasoning_effort) = {
        let mut overrides =
            override_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(resolved) = overrides.model.take() {
            *model = resolved.clone();
            state.set_model(resolved);
        }
        (overrides.max_tokens, overrides.temperature, overrides.reasoning_effort)
    };
    // 请求要素以瀑布输出草稿为准（尊重 listener 改写，仅本请求生效）；视图已由
    // 调用方在 preStep 边界固定，请求期间上下文与视图零变更。参数面取覆写值，
    // 未覆写字段保留装配值。
    let draft = route.draft;
    let llm_messages = (config.hooks.convert_to_llm)(agent_messages);
    // 图像预算管线（ADR-016，provider 调用前的最终防线，顺序固定）：
    // ① 引用还原：本地路径引用读盘还原为 data URL（截图「图片块顶层直出」
    //    结果经 convert_to_llm 压平后以 local_path 引用进入 images）；
    // ② 单图限幅（1568 长边 / ≤1.15MP / ≤1MB，CPU 密集经 spawn_blocking）；
    // ③ 老图淘汰（请求视图仅保留最近 MAX_CONTEXT_IMAGES 张）；
    // ④ 请求体总量护栏（超 MAX_REQUEST_BODY_BYTES 渐进降载）。
    // 仅作用于本请求视图，state/transcript 原件不动。
    let llm_messages = crate::tools::resolve_file_image_refs_async(llm_messages).await;
    let llm_messages = crate::tools::budget_messages_async(llm_messages).await;
    let llm_messages = crate::tools::evict_old_images(llm_messages);
    let llm_messages = crate::tools::enforce_request_body_budget(llm_messages);
    let request = LlmRequestContext {
        model: draft.model,
        system_prompt: draft.system_prompt,
        messages: llm_messages,
        tools: draft.tool_definitions,
        max_tokens: ov_max_tokens.unwrap_or(config.max_tokens),
        stream_usage: config.stream_usage,
        temperature: ov_temperature.or(config.temperature),
        top_p: config.top_p,
        top_k: config.top_k,
        thinking: config.thinking.clone(),
        reasoning_effort: ov_reasoning_effort.or(config.reasoning_effort),
        reasoning_efforts: config.reasoning_efforts.clone(),
        thinking_format: config.thinking_format,
        cancel: cancel.clone(),
    };

    state.set_stage(RunStage::StepStreaming);
    stream_assistant_message(stream, &request, emit).await
}

/// 流式请求 assistant 消息：`MessageStart → MessageUpdate* → MessageEnd`。
///
/// 增量经 `apply_delta` 累积为部分快照随 [`AgentEvent::MessageUpdate`] 发射；
/// 落定以 [`LlmStreamItem::Done`] 为权威（错误进流契约）。
async fn stream_assistant_message(
    stream: &Arc<dyn LlmStream>,
    request: &LlmRequestContext,
    emit: &EventSink,
) -> AssistantMessage {
    let mut partial = AssistantMessage::empty(request.model.clone());
    emit(AgentEvent::MessageStart {
        message: AgentMessage::Assistant(partial.clone()),
    });

    let mut items = stream.stream(request).await;
    while let Some(item) = futures_util::StreamExt::next(&mut items).await {
        match item {
            LlmStreamItem::Delta(delta) => {
                apply_delta(&mut partial, &delta);
                emit(AgentEvent::MessageUpdate {
                    message: partial.clone(),
                    delta,
                });
            }
            // 流级重试：原尝试部分增量作废，重置部分快照并通知下游。
            LlmStreamItem::Retrying { attempt, max_retries, delay_ms, reason } => {
                partial = AssistantMessage::empty(request.model.clone());
                emit(AgentEvent::ProviderRetrying { attempt, max_retries, delay_ms, reason });
            }
            LlmStreamItem::Done(final_message) => {
                emit(AgentEvent::MessageEnd {
                    message: AgentMessage::Assistant(final_message.clone()),
                });
                return final_message;
            }
        }
    }

    // 契约要求实现方以 Done 收尾；缺失视为传输错误（防御性归一）。
    let fallback = AssistantMessage {
        stop_reason: StopReason::Error,
        error_message: Some("llm stream ended without a final message".into()),
        ..partial
    };
    emit(AgentEvent::MessageEnd {
        message: AgentMessage::Assistant(fallback.clone()),
    });
    fallback
}

/// 把流式增量累积进部分快照：text/thinking 追加到末尾同类块，工具调用块在
/// `ToolCallStart` 时出现（参数 JSON 增量不进快照，落定时由 Done 提供）。
fn apply_delta(partial: &mut AssistantMessage, delta: &StreamDelta) {
    match delta {
        StreamDelta::Text { text } => {
            if let Some(ava_providers::ContentBlock::Text { text: t }) = partial.content.last_mut()
            {
                t.push_str(text);
            } else {
                partial
                    .content
                    .push(ava_providers::ContentBlock::Text { text: text.clone() });
            }
        }
        StreamDelta::Thinking { thinking } => {
            if let Some(ava_providers::ContentBlock::Thinking { thinking: t }) =
                partial.content.last_mut()
            {
                t.push_str(thinking);
            } else {
                partial.content.push(ava_providers::ContentBlock::Thinking {
                    thinking: thinking.clone(),
                });
            }
        }
        StreamDelta::ToolCallStart { id, name, .. } => {
            partial.content.push(ava_providers::ContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: serde_json::json!({}),
            });
        }
        StreamDelta::ToolCallInput { .. } | StreamDelta::BlockStop { .. } => {}
    }
}
