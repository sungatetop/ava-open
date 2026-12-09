//! H1：step 化事件断言——StepStart/StepEnd 编号（turn 内递增、跨 turn 归位）、
//! step_end 的 finally 语义与 usage 口径（对齐 dsh step/start·step/end）。

mod common;

use std::sync::{Arc, Mutex};

use common::{
    collector, full_convert, scripted_step_batches, scripted_turn_batches, text_turn, tool_turn,
    MockStream, TestTool, MODEL,
};
use tokio_util::sync::CancellationToken;

use ava_harness::{run_agent_loop, AgentContext, AgentEvent, AgentMessage, LoopConfig};

#[tokio::test]
async fn tool_round_keeps_single_turn_with_two_steps() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream,
        emit,
    )
    .await
    .unwrap();

    // 工具续步同 turn：编号 (1,1) → (1,2)；turn_start 仅一次。
    let starts: Vec<(u32, u32)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::StepStart { turn, step } => Some((*turn, *step)),
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec![(1, 1), (1, 2)]);
    let turn_starts = events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, AgentEvent::TurnStart { .. }))
        .count();
    assert_eq!(turn_starts, 1);
}

#[tokio::test]
async fn follow_up_turn_resets_step_number() {
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.prepare_turn = Some(scripted_turn_batches(vec![
        vec![AgentMessage::user_text("follow")],
        vec![],
    ]));
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream,
        emit,
    )
    .await
    .unwrap();

    // 两个 turn：编号 (1,1) → (2,1)；StepEnd 编号与 StepStart 一一对应。
    let starts: Vec<(u32, u32)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::StepStart { turn, step } => Some((*turn, *step)),
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec![(1, 1), (2, 1)]);
    let ends: Vec<(u32, u32)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::StepEnd { turn, step, .. } => Some((*turn, *step)),
            _ => None,
        })
        .collect();
    assert_eq!(ends, vec![(1, 1), (2, 1)]);
}

#[tokio::test]
async fn step_end_error_path_still_emits() {
    // 错误进流：step_end 照常发射（finally 语义），usage 为错误消息零值。
    let error_message = ava_harness::AssistantMessage::error(MODEL, "boom", /*aborted*/ false);
    let stream = MockStream::scripted(vec![vec![ava_harness::LlmStreamItem::Done(error_message)]]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, common::pass_through());
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream,
        emit,
    )
    .await
    .unwrap();

    let ends: Vec<(u32, u32, ava_providers::Usage)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::StepEnd { turn, step, usage } => Some((*turn, *step, usage.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(ends, vec![(1, 1, ava_providers::Usage::default())]);
}

#[tokio::test]
async fn max_tool_steps_caps_tool_steps() {
    // 生效步上限由宿主装配时算好后经 LoopConfig 下发（goal 续轮闸门等策略
    // 合成留在宿主，内核不感知 goal）；max_tool_steps=3 时三个工具步完整
    // 执行后达上限收口（工具批次后停，不再发起第 4 个请求）。
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        tool_turn(vec![("c2", "echo", serde_json::json!({}))]),
        tool_turn(vec![("c3", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.max_tool_steps = Some(3);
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

    let tool_result_count = messages
        .iter()
        .filter(|m| matches!(m, AgentMessage::ToolResult(_)))
        .count();
    assert_eq!(tool_result_count, 3);
    // 达 3 步上限即收口（工具批次后停，不再发起第 4 个请求）。
    assert_eq!(stream.request_count(), 3);
}

#[tokio::test]
async fn deferred_context_injects_via_prepare_step() {
    // H4：收口收尾（wrapup / 延迟上下文）由宿主组合进 `prepare_step`——在后
    // 续 step 边界注入（对齐 dsh exec.deferContext 语义的宿主侧实现）：
    // step1 工具调用 → step2 注入 wrapup 后模型给出最终回复，turn 收口
    // （插话不再延续 turn，由工具续步同 turn 承载）。
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("summary"),
    ]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.prepare_step = Some(scripted_step_batches(vec![
        vec![],
        vec![AgentMessage::user_meta_text("wrapup: summarize now")],
    ]));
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

    // 两步同 turn（无新轮）；wrapup 文本进入第二次请求。
    let starts: Vec<(u32, u32)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::StepStart { turn, step } => Some((*turn, *step)),
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec![(1, 1), (1, 2)]);
    let turn_starts = events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, AgentEvent::TurnStart { .. }))
        .count();
    assert_eq!(turn_starts, 1);
    assert_eq!(stream.request_count(), 2);
    let request = stream.last_request().unwrap();
    assert!(request.messages.iter().any(|m| {
        m.content
            .iter()
            .any(|b| matches!(b, ava_providers::InputContentBlock::Text { text } if text.contains("wrapup: summarize now")))
    }));
}
