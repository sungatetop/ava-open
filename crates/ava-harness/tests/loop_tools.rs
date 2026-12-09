//! M2：工具轮断言——并行/顺序、before/after 钩子、terminate 整批规则、length
//! 截断失败（mock LlmStream + TestTool，全离线）。

mod common;

use std::sync::{Arc, Mutex};

use ava_harness::{
    run_agent_loop, AfterToolCallInput, AfterToolCallResult, AgentContext, AgentMessage,
    BeforeToolCallInput, BeforeToolCallResult, LoopConfig, StopReason, ToolExecutionMode,
};
use ava_providers::ContentBlock;
use common::{
    assistant_message, collector, full_convert, label, tool_end_ids, tool_turn, text_turn, MockStream,
    TestTool, MODEL,
};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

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

#[tokio::test]
async fn tool_result_images_flatten_into_llm_request() {
    // 工具结果以 ContentBlock::Image 块承载截图；convert_to_llm 压平进
    // ToolResultContentBlock.images（OpenAI 线协议 tool 结果无图片位）。
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let data_url = "data:image/png;base64,aGVsbG8=".to_string();
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "screenshot", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(
        TestTool::new("screenshot", executed.clone()).with_images(vec![data_url.clone()]),
    ));
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("take a screenshot")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 落定的 toolResult 以 Image 块承载图片（块数组建模）。
    let results = tool_results(&messages);
    assert!(results[0]
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::Image { image_url } if *image_url == data_url)));

    // 下发请求：Image 块压平为 ToolResultContentBlock.images。
    let request = stream.last_request().unwrap();
    let Some(ava_providers::InputContentBlock::ToolResult(block)) =
        request.messages[2].content.first()
    else {
        panic!("expected ToolResult block in second request");
    };
    assert_eq!(block.images, vec![data_url]);
    assert_eq!(block.content, "screenshot-done");
}

#[tokio::test]
async fn tool_round_appends_results_and_continues() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed.clone())));
    let config = LoopConfig::new(MODEL, full_convert());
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
    .unwrap().messages;

    // 消息链：user → assistant(tooluse) → toolResult → assistant(text)。
    assert_eq!(messages.len(), 4);
    assert_eq!(tool_results(&messages)[0].tool_call_id, "c1");
    assert_eq!(tool_results(&messages)[0].tool_name, "echo");
    assert!(!tool_results(&messages)[0].is_error);
    assert_eq!(context.messages, messages);

    // 第二次请求携带 toolResult（Role::Tool）。
    assert_eq!(stream.request_count(), 2);
    let request = stream.last_request().unwrap();
    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[2].role, ava_providers::Role::Tool);

    // 事件序列：轮输入公告在 turn 边界（turn_start 前）；工具批次在 assistant
    // 落定后、step_end 前；工具续步同 turn（step 2，不新开 turn），turn_end
    // 收口在最后。
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(
        labels,
        vec![
            "agent_start",
            "message_start:user",
            "message_end:user",
            "turn_start",
            "step_start",
            "message_start:assistant",
            "message_update",
            "message_update",
            "message_end:assistant",
            "tool_execution_start",
            "tool_execution_end",
            "message_start:tool_result",
            "message_end:tool_result",
            "step_end",
            "step_start",
            "message_start:assistant",
            "message_update",
            "message_update",
            "message_end:assistant",
            "step_end",
            "turn_end",
            "agent_end",
        ]
    );
}

#[tokio::test]
async fn parallel_end_completes_out_of_order_results_keep_source_order() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![
            ("c1", "slow", serde_json::json!({})),
            ("c2", "fast", serde_json::json!({})),
        ]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("slow", executed.clone()).with_delay_ms(100)));
    context.tools.push(Arc::new(TestTool::new("fast", executed.clone())));
    let config = LoopConfig::new(MODEL, full_convert());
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
    .unwrap().messages;

    // ToolExecutionEnd 按完成序：fast(c2) 先于 slow(c1)。
    assert_eq!(tool_end_ids(&events.lock().unwrap()), vec!["c2".to_string(), "c1".to_string()]);
    // toolResult 消息按 assistant 源序落定：c1 在前。
    let results = tool_results(&messages);
    assert_eq!(
        results.iter().map(|t| t.tool_call_id.as_str()).collect::<Vec<_>>(),
        vec!["c1", "c2"]
    );
    // 执行完成序与事件一致：fast 先返回。
    assert_eq!(*executed.lock().unwrap(), vec!["fast".to_string(), "slow".to_string()]);
}

#[tokio::test]
async fn sequential_mode_executes_strictly_in_order() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![
            ("c1", "first", serde_json::json!({})),
            ("c2", "second", serde_json::json!({})),
        ]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("first", executed.clone()).with_delay_ms(20)));
    context.tools.push(Arc::new(TestTool::new("second", executed.clone()).with_delay_ms(20)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.tool_execution = ToolExecutionMode::Sequential;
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

    // 顺序模式：start/end 严格成对交错，无并发穿插。
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    let tool_events: Vec<&String> = labels
        .iter()
        .filter(|l| l.starts_with("tool_execution_"))
        .collect();
    assert_eq!(
        tool_events,
        vec![
            &"tool_execution_start".to_string(),
            &"tool_execution_end".to_string(),
            &"tool_execution_start".to_string(),
            &"tool_execution_end".to_string(),
        ]
    );
    assert_eq!(*executed.lock().unwrap(), vec!["first".to_string(), "second".to_string()]);
}

#[tokio::test]
async fn tool_level_sequential_mode_overrides_parallel() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![
            ("c1", "first", serde_json::json!({})),
            ("c2", "second", serde_json::json!({})),
        ]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    // 全局 Parallel（默认），但两个工具均声明 sequential → 整批顺序执行。
    context.tools.push(Arc::new(
        TestTool::new("first", executed.clone())
            .with_delay_ms(20)
            .with_mode(Some(ToolExecutionMode::Sequential)),
    ));
    context.tools.push(Arc::new(
        TestTool::new("second", executed.clone())
            .with_delay_ms(20)
            .with_mode(Some(ToolExecutionMode::Sequential)),
    ));
    let config = LoopConfig::new(MODEL, full_convert());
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

    assert_eq!(*executed.lock().unwrap(), vec!["first".to_string(), "second".to_string()]);
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    let tool_events: Vec<&String> = labels
        .iter()
        .filter(|l| l.starts_with("tool_execution_"))
        .collect();
    // 每个 end 紧跟其 start（无并发穿插）。
    assert_eq!(
        tool_events,
        vec![
            &"tool_execution_start".to_string(),
            &"tool_execution_end".to_string(),
            &"tool_execution_start".to_string(),
            &"tool_execution_end".to_string(),
        ]
    );
}

#[tokio::test]
async fn before_tool_call_blocks_execution() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![
            ("c1", "free", serde_json::json!({})),
            ("c2", "guarded", serde_json::json!({})),
        ]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("free", executed.clone())));
    context.tools.push(Arc::new(TestTool::new("guarded", executed.clone())));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.before_tool_call = Some(Arc::new(|input: BeforeToolCallInput| {
        let blocked = input.tool_call.name == "guarded";
        Box::pin(async move {
            if blocked {
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some("denied".into()),
                    terminate: false,
                })
            } else {
                None
            }
        }) as BoxFuture<'static, Option<BeforeToolCallResult>>
    }));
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
    .unwrap().messages;

    // 被阻断调用未执行；结果为携带 reason 的错误 toolResult。
    assert_eq!(*executed.lock().unwrap(), vec!["free".to_string()]);
    let results = tool_results(&messages);
    assert_eq!(results.len(), 2);
    assert!(!results[0].is_error);
    assert!(results[1].is_error);
    assert_eq!(
        results[1].content,
        vec![ContentBlock::Text { text: "denied".into() }]
    );
    // 阻断不终止 run：第二次请求照常发生。
    assert_eq!(stream.request_count(), 2);
    // ToolExecutionEnd：被阻断调用在 preflight 期间就地发射（c2 先），放行调用
    // 完成后补发（c1）。
    assert_eq!(
        tool_end_ids(&events.lock().unwrap()),
        vec!["c2".to_string(), "c1".to_string()]
    );
}

#[tokio::test]
async fn terminate_whole_batch_stops_run() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    // 脚本仅一轮：若 run 未提前停止，第二次请求会拿到空流并归一为 Error 收尾。
    let stream = MockStream::scripted(vec![tool_turn(vec![
        ("c1", "stop_a", serde_json::json!({})),
        ("c2", "stop_b", serde_json::json!({})),
    ])]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("stop_a", executed.clone()).with_terminate(true)));
    context.tools.push(Arc::new(TestTool::new("stop_b", executed.clone()).with_terminate(true)));
    let config = LoopConfig::new(MODEL, full_convert());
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
    .unwrap().messages;

    // 整批 terminate 一致 → 提前结束，仅一次请求。
    assert_eq!(stream.request_count(), 1);
    assert_eq!(messages.len(), 4);
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_start").count(), 1);
}

#[tokio::test]
async fn partial_terminate_continues() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![
            ("c1", "stopper", serde_json::json!({})),
            ("c2", "normal", serde_json::json!({})),
        ]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("stopper", executed.clone()).with_terminate(true)));
    context.tools.push(Arc::new(TestTool::new("normal", executed.clone())));
    let config = LoopConfig::new(MODEL, full_convert());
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
    .unwrap().messages;

    // 仅部分 terminate → 不提前终止，续轮到文本收尾。
    assert_eq!(stream.request_count(), 2);
    assert_eq!(messages.len(), 5);
    assert!(matches!(messages.last(), Some(AgentMessage::Assistant(_))));
}

#[tokio::test]
async fn length_stop_fails_all_tool_calls_without_executing() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let truncated = assistant_message(
        "",
        vec![("c1", "echo", serde_json::json!({}))],
        StopReason::Length,
    );
    let stream = MockStream::scripted(vec![
        vec![ava_harness::LlmStreamItem::Done(truncated)],
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed.clone())));
    let config = LoopConfig::new(MODEL, full_convert());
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
    .unwrap().messages;

    // 工具未执行；整批以错误结果落定并续轮。
    assert!(executed.lock().unwrap().is_empty());
    let results = tool_results(&messages);
    assert_eq!(results.len(), 1);
    assert!(results[0].is_error);
    match &results[0].content[0] {
        ContentBlock::Text { text } => assert!(text.contains("truncated")),
        other => panic!("expected text content, got {other:?}"),
    }
    assert_eq!(stream.request_count(), 2);
}

#[tokio::test]
async fn after_tool_call_overrides_result() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed.clone())));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.after_tool_call = Some(Arc::new(|input: AfterToolCallInput| {
        let patch = input.tool_call.name == "echo";
        Box::pin(async move {
            if patch {
                Some(AfterToolCallResult {
                    content: Some(vec![ContentBlock::Text { text: "overridden".into() }]),
                    details: Some(serde_json::json!({ "patched": true })),
                    is_error: Some(true),
                    terminate: None,
                })
            } else {
                None
            }
        }) as BoxFuture<'static, Option<AfterToolCallResult>>
    }));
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
    .unwrap().messages;

    let results = tool_results(&messages);
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].content,
        vec![ContentBlock::Text { text: "overridden".into() }]
    );
    assert_eq!(results[0].details, serde_json::json!({ "patched": true }));
    assert!(results[0].is_error);
}

#[tokio::test]
async fn unknown_tool_yields_error_result() {
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "missing", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, full_convert());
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
    .unwrap().messages;

    let results = tool_results(&messages);
    assert_eq!(results.len(), 1);
    assert!(results[0].is_error);
    match &results[0].content[0] {
        ContentBlock::Text { text } => assert_eq!(text, "Tool missing not found"),
        other => panic!("expected text content, got {other:?}"),
    }
    assert_eq!(stream.request_count(), 2);
}

/// 参数归一化桩：`prepare_arguments` 把 `path` 值转大写，验证 preflight 生效
/// （执行体收到的为归一化后参数）。
struct NormalizingTool {
    received: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl ava_harness::AgentTool for NormalizingTool {
    fn definition(&self) -> ava_providers::ToolDefinition {
        ava_providers::ToolDefinition {
            name: "norm".into(),
            description: None,
            input_schema: serde_json::json!({ "type": "object" }),
        }
    }

    fn prepare_arguments(&self, arguments: serde_json::Value) -> serde_json::Value {
        match arguments.get("path").and_then(|v| v.as_str()) {
            Some(path) => serde_json::json!({ "path": path.to_uppercase() }),
            None => arguments,
        }
    }

    fn execute(
        &self,
        call: &ava_providers::ToolCall,
        _cancel: &tokio_util::sync::CancellationToken,
        _update: ava_harness::ToolProgressFn,
    ) -> BoxFuture<'_, Result<ava_harness::AgentToolResult, ava_harness::ToolFailure>> {
        let received = self.received.clone();
        let arguments = call.arguments.clone();
        Box::pin(async move {
            received
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(arguments);
            Ok(ava_harness::AgentToolResult::text("norm-done"))
        })
    }
}

#[tokio::test]
async fn prepare_arguments_normalizes_input_before_execute() {
    let received: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "norm", serde_json::json!({ "path": "a.txt" }))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(NormalizingTool { received: received.clone() }));
    let config = LoopConfig::new(MODEL, full_convert());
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

    // 执行体收到的是 prepare_arguments 归一化后的参数。
    assert_eq!(
        *received.lock().unwrap(),
        vec![serde_json::json!({ "path": "A.TXT" })]
    );
}
