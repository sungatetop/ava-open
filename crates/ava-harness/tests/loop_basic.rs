//! M1：文本轮事件序列断言（mock LlmStream，全离线）。

mod common;

use common::{collector, label, pass_through, text_turn, MockStream, MODEL};
use tokio_util::sync::CancellationToken;

use ava_harness::{
    run_agent_loop, run_agent_loop_continue, AgentContext, AgentEvent, AgentMessage, AssistantMessage,
    LoopConfig, LlmStreamItem, StopReason,
};

#[tokio::test]
async fn single_text_turn_emits_full_sequence() {
    let stream = MockStream::scripted(vec![text_turn("hello")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, pass_through());
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream,
        emit,
    )
    .await
    .unwrap().messages;

    // 返回消息与上下文一致：prompt + assistant。
    assert_eq!(
        messages,
        vec![
            AgentMessage::user_text("hi"),
            AgentMessage::Assistant(AssistantMessage::text(MODEL, "hello")),
        ]
    );
    assert_eq!(context.messages, messages);

    // 事件序列整体断言：轮输入公告在 turn 边界（turn_start 前，本轮输入先
    // 落位），step_end 为落定后 finally 语义。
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
            "step_end",
            "turn_end",
            "agent_end",
        ]
    );

    // MessageUpdate 快照随增量累积（"he" → "hello"）。
    let snapshots: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageUpdate { message, .. } => match &message.content[0] {
                ava_providers::ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(snapshots, vec!["he".to_string(), "hello".to_string()]);
}

#[tokio::test]
async fn error_stop_reason_ends_run_without_tools() {
    let error_message = AssistantMessage::error(MODEL, "boom", /*aborted*/ false);
    let stream = MockStream::scripted(vec![vec![LlmStreamItem::Done(error_message.clone())]]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, pass_through());
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream,
        emit,
    )
    .await
    .unwrap().messages;

    // 错误收尾消息进入上下文，stop_reason = error（error 构造无内容块）。
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[1],
        AgentMessage::Assistant(AssistantMessage {
            stop_reason: StopReason::Error,
            error_message: Some("boom".into()),
            ..AssistantMessage::empty(MODEL)
        })
    );

    // 事件序列：无 message_update（无增量），step_end/turn_end/agent_end 照常发射
    // （step_end 为 finally 语义）；轮输入公告在 turn 边界（turn_start 前）。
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
            "message_end:assistant",
            "step_end",
            "turn_end",
            "agent_end",
        ]
    );
}

#[tokio::test]
async fn continue_validates_tail_and_runs() {
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, pass_through());
    let cancel = CancellationToken::new();

    // 空上下文与 assistant 结尾均非法续跑。
    let err = run_agent_loop_continue(&mut context, &config, &cancel, MockStream::scripted(vec![]), emit.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, ava_harness::LoopError::InvalidContinue("no messages in context")));

    context.messages.push(AgentMessage::Assistant(AssistantMessage::text(MODEL, "tail")));
    let err = run_agent_loop_continue(&mut context, &config, &cancel, MockStream::scripted(vec![]), emit.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, ava_harness::LoopError::InvalidContinue("last message is assistant")));

    // user 结尾合法：续跑不注入 prompt，直接请求。
    *context.messages.last_mut().unwrap() = AgentMessage::user_text("ready");
    let stream = MockStream::scripted(vec![text_turn("resumed")]);
    let messages = run_agent_loop_continue(&mut context, &config, &cancel, stream, emit.clone())
        .await
        .unwrap().messages;

    assert_eq!(
        messages,
        vec![AgentMessage::Assistant(AssistantMessage::text(MODEL, "resumed"))]
    );
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(
        labels,
        vec![
            // 非法续跑在校验阶段即返回 Err（AgentStart 之前），不发射任何事件。
            // 合法续跑无轮输入公告（无首轮输入，直接请求）。
            "agent_start",
            "turn_start",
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
async fn convert_to_llm_filters_custom_messages() {
    let stream = MockStream::scripted(vec![text_turn("ok")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.messages.push(AgentMessage::user_text("real"));
    context.messages.push(AgentMessage::Custom(ava_harness::CustomMessage {
        kind: "ui-note".into(),
        payload: serde_json::json!({ "hidden": true }),
    }));
    let config = LoopConfig::new(MODEL, pass_through());
    let cancel = CancellationToken::new();

    run_agent_loop(vec![], &mut context, &config, &cancel, stream.clone(), emit)
        .await
        .unwrap();

    // 请求仅携带过滤后的 user 消息；Custom 被剔除。
    let request = stream.last_request().unwrap();
    assert_eq!(request.messages.len(), 1);
    assert_eq!(request.model, MODEL);
    assert_eq!(request.max_tokens, 32 * 1024);
    assert_eq!(request.tools.len(), 0);
}
