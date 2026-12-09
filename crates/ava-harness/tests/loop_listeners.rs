//! M4：Listener 瀑布集成断言——on_event 扇出与运行阶段快照（RunStage）、
//! pre_step 注入/拒绝、tool 准入 Deny、request 改写（仅本请求生效）、
//! request_error 重试与预算耗尽直落（mock LlmStream + TestTool，全离线）。

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ava_harness::waterfall::{BoxFuture, Next};
use ava_harness::{
    run_agent_loop, AgentContext, AgentEvent, AgentMessage, ClaimedInput, Listener, ListenerCtx,
    LoopConfig, PreStepDecision, RequestError, RequestPreparation, RetryDecision, StepRoute,
    StopReason, ToolAdmission, TurnReason, LlmStreamItem,
};
use ava_providers::{ContentBlock, InputMessage, ToolCall};
use common::{
    assistant_message, collector, full_convert, label, text_of, text_turn, tool_turn, MockStream,
    TestTool, MODEL,
};
use tokio_util::sync::CancellationToken;

/// 扇出记录四元组：(RunStage 快照, 事件标签, turn, step)。
type FanoutRecord = (String, String, u32, u32);

/// 可配置记录型 listener：默认全透传（纯观测），按需开启注入/拒绝/改写行为。
#[derive(Default)]
struct ScriptedListener {
    /// 扇出记录。
    events: Arc<Mutex<Vec<FanoutRecord>>>,
    /// turn_stopping 收到的阶段快照。
    turn_stoppings: Arc<Mutex<Vec<String>>>,
    /// request_error 收到的错误消息（验证瀑布是否被征询）。
    error_consults: Arc<Mutex<Vec<String>>>,
    /// pre_step 批次后追加注入（一次性消费）。
    inject: Arc<Mutex<Option<String>>>,
    /// 首次 pre_step 拒绝本步（消费后复位）。
    reject_first: Arc<AtomicBool>,
    /// tool 瀑布拒绝该工具名。
    deny_tool: Option<&'static str>,
    /// request 草稿模型改写（一次性消费——验证改写仅本请求生效、不写回循环）。
    rewrite_model: Arc<Mutex<Option<String>>>,
    /// request_error 判 `Retry { delay_ms: 0 }`（否则透传终端 = Abort）。
    retry_on_error: bool,
}

impl Listener for ScriptedListener {
    fn on_event(&self, ctx: &ListenerCtx, event: &AgentEvent) {
        self.events
            .lock()
            .unwrap()
            .push((ctx.state.clone(), label(event), ctx.turn, ctx.step));
    }

    fn pre_step(
        &self,
        _ctx: ListenerCtx,
        input: ClaimedInput,
        next: Next<ClaimedInput, PreStepDecision>,
    ) -> BoxFuture<PreStepDecision> {
        // 决策输入在同步段取定（BoxFuture 隐含 'static，不借用 &self）。
        let reject = self.reject_first.swap(false, Ordering::SeqCst);
        let inject = self.inject.lock().unwrap().take();
        Box::pin(async move {
            if reject {
                return PreStepDecision::Reject { reason: "rejected by listener".into() };
            }
            let mut decision = next(input).await;
            if let Some(text) = inject {
                if let PreStepDecision::Enter { messages } = &mut decision {
                    messages.push(AgentMessage::user_text(text));
                }
            }
            decision
        })
    }

    fn request(
        &self,
        _ctx: ListenerCtx,
        draft: RequestPreparation,
        next: Next<RequestPreparation, StepRoute>,
    ) -> BoxFuture<StepRoute> {
        let rewrite = self.rewrite_model.lock().unwrap().take();
        Box::pin(async move {
            let mut route = next(draft).await;
            if let Some(model) = rewrite {
                route.draft.model = model;
            }
            route
        })
    }

    fn request_error(
        &self,
        _ctx: ListenerCtx,
        error: RequestError,
        next: Next<RequestError, RetryDecision>,
    ) -> BoxFuture<RetryDecision> {
        let consults = self.error_consults.clone();
        let retry = self.retry_on_error;
        Box::pin(async move {
            consults.lock().unwrap().push(error.message.clone());
            if retry {
                RetryDecision::Retry { delay_ms: 0 }
            } else {
                next(error).await
            }
        })
    }

    fn tool(
        &self,
        _ctx: ListenerCtx,
        call: ToolCall,
        next: Next<ToolCall, ToolAdmission>,
    ) -> BoxFuture<ToolAdmission> {
        let deny = self.deny_tool;
        Box::pin(async move {
            if deny == Some(call.name.as_str()) {
                return ToolAdmission::Deny {
                    call,
                    reason: "blocked by listener".into(),
                    terminate: false,
                };
            }
            next(call).await
        })
    }

    fn turn_stopping(&self, ctx: ListenerCtx) -> BoxFuture<()> {
        let stoppings = self.turn_stoppings.clone();
        Box::pin(async move {
            stoppings.lock().unwrap().push(ctx.state);
        })
    }
}

/// 从扇出记录中取首个指定标签事件的阶段快照。
fn state_of<'a>(observed: &'a [FanoutRecord], label: &str) -> &'a str {
    let idx = observed.iter().position(|(_, l, _, _)| l == label).unwrap();
    &observed[idx].0
}

/// 断言辅助：从 run 返回消息中提取 toolResult 消息。
fn tool_results(messages: &[AgentMessage]) -> Vec<&ava_harness::ToolResultMessage> {
    messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(t) => Some(t),
            _ => None,
        })
        .collect()
}

/// 错误收尾轮脚本：直接以 `StopReason::Error` 落定（错误进流契约）。
fn error_turn() -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(assistant_message("", vec![], StopReason::Error))]
}

#[tokio::test]
async fn on_event_fanout_carries_run_stage_snapshot() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let listener = Arc::new(ScriptedListener::default());
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 扇出 parity：sink 收到的每个事件都被 on_event 同步扇出
    // （wrapped sink——宿主落盘先行、listener 扇出随后）。
    let observed = listener.events.lock().unwrap().clone();
    let collected: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    let fanout_labels: Vec<String> = observed.iter().map(|(_, l, _, _)| l.clone()).collect();
    assert_eq!(fanout_labels, collected);

    // 阶段快照：各边界事件携带发射时刻的 RunStage/turn/step。
    assert_eq!(
        observed[0],
        ("TurnBoundary".to_string(), "agent_start".to_string(), 0, 0)
    );
    assert_eq!(state_of(&observed, "step_start"), "StepPreparing");
    assert_eq!(state_of(&observed, "message_start:assistant"), "StepStreaming");
    let (_, _, turn, step) = observed
        .iter()
        .find(|(_, l, _, _)| l == "tool_execution_start")
        .unwrap();
    assert_eq!((state_of(&observed, "tool_execution_start"), *turn, *step), ("StepExecuting", 1, 1));
    assert_eq!(state_of(&observed, "step_end"), "StepSettling");
    // 自然收口的 turn_end 在切 TurnBoundary 前发射（快照仍为 StepSettling）。
    assert_eq!(state_of(&observed, "turn_end"), "StepSettling");
    // run 收尾 AgentEnd 时阶段已回到 turn 边界。
    assert_eq!(
        *observed.last().unwrap(),
        ("TurnBoundary".to_string(), "agent_end".to_string(), 1, 2)
    );
    // turn_stopping 串行回调在 TurnBoundary 阶段（每 turn 一次）。
    assert_eq!(*listener.turn_stoppings.lock().unwrap(), vec!["TurnBoundary".to_string()]);
}

#[tokio::test]
async fn pre_step_listener_injects_into_step_input() {
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, events) = collector();
    let listener = Arc::new(ScriptedListener {
        inject: Arc::new(Mutex::new(Some("steer-from-listener".to_string()))),
        ..ScriptedListener::default()
    });
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 注入消息随 commit_inputs 统一公告落盘，随本步请求进入模型。
    let request = stream.last_request().unwrap();
    assert_eq!(
        request.messages,
        vec![
            InputMessage::user_text("hi"),
            InputMessage::user_text("steer-from-listener"),
        ]
    );
    // 公告两次：轮输入 user（turn 边界）+ 注入 user（commit_inputs）。
    let user_starts = events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, AgentEvent::MessageStart { message: AgentMessage::User(_) }))
        .count();
    assert_eq!(user_starts, 2);
    assert_eq!(stream.request_count(), 1);
}

#[tokio::test]
async fn pre_step_listener_reject_ends_run_aborted_without_request() {
    let stream = MockStream::scripted(vec![text_turn("never")]);
    let (emit, events) = collector();
    let listener = Arc::new(ScriptedListener {
        reject_first: Arc::new(AtomicBool::new(true)),
        ..ScriptedListener::default()
    });
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 拒绝本步：不发请求，领取的消息保持移除（持久取消），Aborted 收口。
    assert_eq!(stream.request_count(), 0);
    assert!(matches!(output.reason, TurnReason::Aborted));
    assert_eq!(output.messages.len(), 1);
    // 事件全序：step_start 后直接 step_end 收尾（无请求、无消息公告）。
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(
        labels,
        vec![
            "agent_start",
            "message_start:user",
            "message_end:user",
            "turn_start",
            "step_start",
            "step_end",
            "turn_end",
            "agent_end",
        ]
    );
}

#[tokio::test]
async fn tool_listener_deny_blocks_execution_with_error_result() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![
            ("c1", "free", serde_json::json!({})),
            ("c2", "guarded", serde_json::json!({})),
        ]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let listener = Arc::new(ScriptedListener {
        deny_tool: Some("guarded"),
        ..ScriptedListener::default()
    });
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("free", executed.clone())));
    context.tools.push(Arc::new(TestTool::new("guarded", executed.clone())));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap()
    .messages;

    // Deny 的调用不执行；放行调用照常执行。
    assert_eq!(*executed.lock().unwrap(), vec!["free".to_string()]);
    // 被拒调用合成错误 ToolResult（维持 assistant/toolResult 配对），reason 原样。
    let results = tool_results(&messages);
    assert_eq!(results.len(), 2);
    assert!(!results[0].is_error);
    assert!(results[1].is_error);
    assert!(results[1]
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::Text { text } if text == "blocked by listener")));
    // terminate = false：不终止整批，工具续步照常请求。
    assert_eq!(stream.request_count(), 2);
}

#[tokio::test]
async fn request_listener_rewrites_model_per_request_only() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let listener = Arc::new(ScriptedListener {
        rewrite_model: Arc::new(Mutex::new(Some("listener-model".to_string()))),
        ..ScriptedListener::default()
    });
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 首次请求走改写模型；改写不写回循环状态，第二次请求回到配置模型
    // （对照 prepare_request 钩子覆写——后者会写回后续请求）。
    assert_eq!(
        stream.request_models(),
        vec!["listener-model".to_string(), MODEL.to_string()]
    );
}

#[tokio::test]
async fn request_error_listener_retries_then_succeeds() {
    let stream = MockStream::scripted(vec![error_turn(), text_turn("recovered")]);
    let (emit, _events) = collector();
    let listener = Arc::new(ScriptedListener {
        retry_on_error: true,
        ..ScriptedListener::default()
    });
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.max_retries = 1;
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 瀑布判 Retry：退避 0ms 立即重试，第二次请求成功。
    assert_eq!(stream.request_count(), 2);
    // 中间失败尝试不落定：仅 user + 成功 assistant 进输出。
    assert_eq!(output.messages.len(), 2);
    let Some(AgentMessage::Assistant(last)) = output.messages.last() else {
        panic!("expected assistant last");
    };
    assert_eq!(text_of(last), "recovered");
    // 瀑布被征询一次，错误消息为 provider 落定的 error_message（此处为空）。
    assert_eq!(*listener.error_consults.lock().unwrap(), vec![String::new()]);
}

#[tokio::test]
async fn request_error_without_budget_falls_through_to_error_finish() {
    let stream = MockStream::scripted(vec![error_turn()]);
    let (emit, _events) = collector();
    let listener = Arc::new(ScriptedListener {
        retry_on_error: true,
        ..ScriptedListener::default()
    });
    let mut context = AgentContext::new();
    // 默认 max_retries = 0：预算检查先于瀑布 dispatch，listener 不被征询。
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.listeners.push(listener.clone());
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    assert_eq!(stream.request_count(), 1);
    assert!(listener.error_consults.lock().unwrap().is_empty());
    // 错误消息照常落定收尾（错误进流契约）。
    let Some(AgentMessage::Assistant(last)) = output.messages.last() else {
        panic!("expected assistant last");
    };
    assert_eq!(last.stop_reason, StopReason::Error);
    assert!(matches!(output.reason, TurnReason::Error));
}
