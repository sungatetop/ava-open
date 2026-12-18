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

/// 构造 `width x height` 纯色 PNG 的 data URL（集成测试专用）。
#[allow(clippy::unwrap_used)] // 测试专用 helper：构造失败即 panic 属预期
fn png_data_url(width: u32, height: u32) -> String {
    use base64::Engine as _;
    let img = image::DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(buf)
    )
}

#[allow(clippy::unwrap_used)] // 测试专用 helper：构造失败即 panic 属预期
fn decode_data_url_payload(url: &str) -> Vec<u8> {
    use base64::Engine as _;
    let (_, payload) = url.split_once(";base64,").unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .unwrap()
}

/// 收集请求视图内工具结果内嵌图片（只读借用）。
fn request_view_images(request: &ava_harness::LlmRequestContext) -> Vec<&str> {
    request
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            InputContentBlock::ToolResult(tr) => Some(tr.images.as_slice()),
            _ => None,
        })
        .flatten()
        .map(String::as_str)
        .collect()
}

#[tokio::test]
async fn request_view_budget_scales_oversized_screenshot() {
    // ADR-016 阶段一（D1）：请求构建层接线图像预算管线——超大截图进入请求
    // 视图前被限幅（长边 ≤1568 / 像素 ≤1.15MP / 字节 ≤1MB），state 原件不动。
    let oversized = png_data_url(2000, 1500);
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.messages.push(AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "screenshot".into(),
        content: vec![ContentBlock::Image { image_url: oversized.clone() }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    }));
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
    let request = stream.last_request().unwrap();
    let images = request_view_images(&request);
    assert_eq!(images.len(), 1, "请求视图应保留 1 张图片");
    let budgeted = images[0];
    assert!(
        budgeted.len() <= 1024 * 1024,
        "预算后字节应 ≤1MB：实际 {}",
        budgeted.len()
    );
    let bytes = decode_data_url_payload(budgeted);
    let img = image::load_from_memory(&bytes).unwrap();
    let (w, h) = (img.width(), img.height());
    assert!(w.max(h) <= 1568, "预算后长边应 ≤1568：实际 {w}x{h}");
    assert!(
        u64::from(w) * u64::from(h) <= 1_150_000,
        "预算后像素应 ≤1.15MP：实际 {w}x{h}"
    );
    // state/transcript 原件不动：context 中仍是原始超大图。
    let AgentMessage::ToolResult(original) = &context.messages[0] else {
        panic!("context[0] 应为 ToolResult");
    };
    let ContentBlock::Image { image_url } = &original.content[0] else {
        panic!("原件第一块应为图片");
    };
    assert_eq!(*image_url, oversized, "state 原件不应被预算管线改写");
}

#[tokio::test]
async fn request_view_evicts_old_images_beyond_quota() {
    // ADR-016 阶段一（D1）：请求视图内老图淘汰——超过 MAX_CONTEXT_IMAGES 的
    // 更早图片替换为文本占位，仅保留最近 4 张（state 原件不动）。
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    for id in 0..6 {
        context.messages.push(AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: format!("c{id}"),
            tool_name: "screenshot".into(),
            content: vec![ContentBlock::Image { image_url: PNG_DATA_URL.into() }],
            details: serde_json::Value::Null,
            is_error: false,
            added_tool_names: Vec::new(),
        }));
    }
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    let output = run_agent_loop(
        vec![AgentMessage::user_text("看最近截图")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    assert_eq!(output.reason, TurnReason::Completed);
    let request = stream.last_request().unwrap();
    let images = request_view_images(&request);
    assert_eq!(images.len(), 4, "请求视图应仅保留最近 4 张图片");
    // 6 条 ToolResult 中前 2 条的图片块被占位替换（请求视图），其余保留图片。
    let tool_results: Vec<&InputContentBlock> = request
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter(|b| matches!(b, InputContentBlock::ToolResult(_)))
        .collect();
    assert_eq!(tool_results.len(), 6);
    for (idx, block) in tool_results.iter().enumerate() {
        let InputContentBlock::ToolResult(tr) = block else { unreachable!() };
        if idx < 2 {
            assert!(tr.images.is_empty(), "老图应被淘汰：idx={idx}");
            assert!(
                tr.content.contains("image removed from earlier context"),
                "淘汰占位缺失：idx={idx}"
            );
        } else {
            assert_eq!(tr.images.len(), 1, "最近 4 张应保留：idx={idx}");
        }
    }
    // state 原件不动：6 条 ToolResult 历史各自仍含 1 个图片块（尾部为轮内
    // 追加的 user/assistant，不在断言范围）。
    let originals: Vec<&ToolResultMessage> = context
        .messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(tr) => Some(tr),
            _ => None,
        })
        .collect();
    assert_eq!(originals.len(), 6, "工具结果历史数量不变");
    for tr in &originals {
        assert_eq!(tr.content.len(), 1, "原件块数不变");
    }
}

#[tokio::test]
async fn request_view_resolves_file_ref_screenshot() {
    // ADR-016 阶段二（D2）：截图「图片块顶层直出」引用式结果端到端——
    // convert_to_llm 把 local_path 压平进 images，引用还原步骤读盘转 data URL，
    // 预算管线限幅；正文不携带 local_path / 原始路径（路径不进消息流）。
    let dir = std::env::temp_dir().join(format!("ava_ref_e2e_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot_path = dir.join("shot.png");
    let img = image::DynamicImage::new_rgb8(2000, 1500);
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    std::fs::write(&shot_path, &png).unwrap();
    let payload = serde_json::json!({
        "type": "image",
        "local_path": shot_path.to_string_lossy(),
        "width": 2000,
        "height": 1500,
        "media_type": "image/png",
    })
    .to_string();

    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.messages.push(AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "computer".into(),
        content: vec![ContentBlock::Text { text: payload }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    }));
    // 走生产 default_convert_to_llm（full_convert 为测试简化版，无媒体压平）。
    let config = LoopConfig::new(MODEL, ava_harness::hooks::default_convert_to_llm());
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
    let request = stream.last_request().unwrap();
    let images = request_view_images(&request);
    assert_eq!(images.len(), 1, "引用应还原为请求视图图片");
    assert!(
        images[0].starts_with("data:image/"),
        "本地引用应还原为 data URL"
    );
    let bytes = decode_data_url_payload(images[0]);
    let budgeted = image::load_from_memory(&bytes).unwrap();
    assert!(
        budgeted.width().max(budgeted.height()) <= 1568,
        "还原后仍应限幅：实际 {}x{}",
        budgeted.width(),
        budgeted.height()
    );
    // 正文不再携带 local_path / 原始路径。
    let joined: String = request
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            InputContentBlock::ToolResult(tr) => Some(tr.content.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined.contains(&shot_path.to_string_lossy().to_string()),
        "local_path 不应留在正文：{joined}"
    );
    let _ = std::fs::remove_dir_all(dir);
}
