//! 视觉门控：非视觉模型（`LoopConfig.vision = false`）的请求视图含图片块时
//! fail-loud——错误收尾且不发 LLM 请求（对齐 dsh `UNSUPPORTED_CONTENT`）。
//! 图片来源覆盖用户附件与工具结果截图两条路径。

mod common;

use std::sync::Arc;

use common::{collector, full_convert, text_turn, tool_turn, MockStream, MODEL};
use tokio_util::sync::CancellationToken;

use ava_harness::{
    run_agent_loop, AgentContext, AgentMessage, LoopConfig, StopReason, ToolResultMessage,
    TurnReason, UserMessage,
};
use ava_providers::{ContentBlock, InputContentBlock};

const PNG_DATA_URL: &str = "data:image/png;base64,AAAA";

fn image_tool_result() -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "screenshot".into(),
        content: vec![ContentBlock::Image { image_url: PNG_DATA_URL.into() }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

fn user_image_message() -> AgentMessage {
    AgentMessage::User(UserMessage {
        content: vec![
            InputContentBlock::Text { text: "描述这张图".into() },
            InputContentBlock::Image { image_url: PNG_DATA_URL.into() },
        ],
        meta: false,
        queue_id: None,
    })
}

fn non_vision_config() -> LoopConfig {
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.vision = false;
    config
}

fn last_assistant_error(output: &ava_harness::RunOutput) -> (&StopReason, &Option<String>) {
    let Some(assistant) = output.messages.iter().rev().find_map(|m| match m {
        AgentMessage::Assistant(a) => Some(a),
        _ => None,
    }) else {
        panic!("输出应含 assistant 消息");
    };
    (&assistant.stop_reason, &assistant.error_message)
}

#[tokio::test]
async fn non_vision_model_rejects_tool_result_image_without_request() {
    let stream = MockStream::scripted(vec![]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.messages.push(image_tool_result());
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("描述截图")],
        &mut context,
        &non_vision_config(),
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // fail-loud：错误收尾、错误信息可读、未发出任何 LLM 请求。
    let (stop_reason, error_message) = last_assistant_error(&output);
    assert_eq!(stop_reason, &StopReason::Error);
    let error = error_message.as_deref().unwrap_or_default();
    assert!(error.contains("不支持图片输入"), "意外错误: {error}");
    assert!(error.contains(MODEL), "错误应含模型名: {error}");
    assert_eq!(stream.request_count(), 0);
}

#[tokio::test]
async fn non_vision_model_rejects_user_image_attachment_without_request() {
    let stream = MockStream::scripted(vec![]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![user_image_message()],
        &mut context,
        &non_vision_config(),
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    let (stop_reason, error_message) = last_assistant_error(&output);
    assert_eq!(stop_reason, &StopReason::Error);
    assert!(
        error_message.as_deref().unwrap_or_default().contains("不支持图片输入"),
        "意外错误: {error_message:?}"
    );
    assert_eq!(stream.request_count(), 0);
}

#[tokio::test]
async fn vision_model_proceeds_with_tool_result_image() {
    // vision=true（默认）时同一历史正常发出请求并完成。
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.messages.push(image_tool_result());
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("描述截图")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    assert_eq!(output.reason, TurnReason::Completed);
    assert_eq!(stream.request_count(), 1);
}

#[tokio::test]
async fn non_vision_model_without_images_is_not_blocked() {
    // 门控只拦图片：纯文本历史在非视觉模型上照常请求。
    let stream = MockStream::scripted(vec![text_turn("ok")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let config = non_vision_config();
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("纯文本问题")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    assert_eq!(output.reason, TurnReason::Completed);
    assert_eq!(stream.request_count(), 1);
}

#[tokio::test]
async fn gate_uses_post_transform_view_and_tool_image_path() {
    // 工具执行产生图片后，下一轮请求才被拦（首轮纯文本放行——请求计数为 1）。
    let executed: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "screenshot", serde_json::json!({}))]),
        // 第二轮应被门控拦截，脚本耗尽不应被消费。
        text_turn("unreachable"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context
        .tools
        .push(Arc::new(common::TestTool::new("screenshot", executed).with_images(vec![
            PNG_DATA_URL.into(),
        ])));
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("截个图")],
        &mut context,
        &non_vision_config(),
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    let (stop_reason, error_message) = last_assistant_error(&output);
    assert_eq!(stop_reason, &StopReason::Error);
    assert!(
        error_message.as_deref().unwrap_or_default().contains("不支持图片输入"),
        "意外错误: {error_message:?}"
    );
    // 首轮纯文本请求放行，第二轮图片请求被拦（脚本第二条未被消费）。
    assert_eq!(stream.request_count(), 1);
}
