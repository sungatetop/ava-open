//! `hooks::mod` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tool_result_agent_message(text: &str) -> Vec<AgentMessage> {
    vec![AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: "computer".into(),
        content: vec![ContentBlock::Text { text: text.into() }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })]
}

fn convert(messages: &[AgentMessage]) -> Vec<InputMessage> {
    (default_convert_to_llm())(messages)
}

#[test]
fn flatten_media_json_local_path_reference_extracted() {
    // 引用式直出（ADR-016 D2）：local_path 抽进 images，正文替换为元数据摘要。
    let piece = serde_json::json!({
        "type": "image",
        "local_path": "C:/data/request-images/shot.jpg",
        "width": 2000,
        "height": 1500,
        "media_type": "image/jpeg",
    })
    .to_string();
    let mut images = Vec::new();
    let compact = flatten_media_json(&piece, &mut images).expect("图片 JSON 应被压平");
    assert_eq!(images, vec!["C:/data/request-images/shot.jpg"]);
    let value: serde_json::Value = serde_json::from_str(&compact).unwrap();
    assert_eq!(value["type"], "image");
    assert_eq!(value["width"], 2000);
    assert_eq!(value["height"], 1500);
    assert_eq!(value["media_type"], "image/jpeg");
    assert!(value.get("local_path").is_none(), "local_path 不应留在正文");
}

#[test]
fn flatten_media_json_inline_base64_to_data_url() {
    // 旧格式（内联 base64）：载荷抽进 images（data URL），修复 base64 进消息流。
    let piece = serde_json::json!({
        "type": "image",
        "source": { "type": "base64", "media_type": "image/png", "data": "QUJD" },
    })
    .to_string();
    let mut images = Vec::new();
    let compact = flatten_media_json(&piece, &mut images).expect("图片 JSON 应被压平");
    assert_eq!(images, vec!["data:image/png;base64,QUJD"]);
    let value: serde_json::Value = serde_json::from_str(&compact).unwrap();
    assert_eq!(value["type"], "image");
    assert!(value.get("source").is_none(), "source 载荷不应留在正文");
}

#[test]
fn flatten_media_json_keeps_projection_contract_fields() {
    // 坐标契约字段（original_* / window）应保留在精简摘要中。
    let piece = serde_json::json!({
        "type": "image",
        "local_path": "C:/data/shot.jpg",
        "width": 1600,
        "height": 1200,
        "original_width": 3200,
        "original_height": 2400,
        "window": "Terminal",
        "media_type": "image/jpeg",
    })
    .to_string();
    let mut images = Vec::new();
    let compact = flatten_media_json(&piece, &mut images).expect("图片 JSON 应被压平");
    let value: serde_json::Value = serde_json::from_str(&compact).unwrap();
    assert_eq!(value["original_width"], 3200);
    assert_eq!(value["original_height"], 2400);
    assert_eq!(value["window"], "Terminal");
}

#[test]
fn flatten_media_json_non_image_json_kept_verbatim() {
    let piece = r#"{"type":"table","rows":3}"#;
    let mut images = Vec::new();
    assert_eq!(flatten_media_json(piece, &mut images), None);
    assert!(images.is_empty());

    let not_json = "plain tool output text";
    let mut images = Vec::new();
    assert_eq!(flatten_media_json(not_json, &mut images), None);
    assert!(images.is_empty());
}

#[test]
fn default_convert_extracts_media_json_from_tool_result() {
    // 端到端：ToolResult 文本（直出图片 JSON）→ images 收到引用、text 为摘要。
    let payload = serde_json::json!({
        "type": "image",
        "local_path": "C:/data/shot.jpg",
        "width": 1280,
        "height": 800,
        "media_type": "image/jpeg",
    })
    .to_string();
    let messages = tool_result_agent_message(&payload);
    let out = convert(&messages);
    assert_eq!(out.len(), 1);
    let InputContentBlock::ToolResult(tr) = &out[0].content[0] else {
        panic!("应为 ToolResult 块");
    };
    assert_eq!(tr.images, vec!["C:/data/shot.jpg"]);
    let value: serde_json::Value = serde_json::from_str(&tr.content).unwrap();
    assert_eq!(value["type"], "image");
    assert!(!tr.content.contains("local_path"), "正文不应携带路径引用");
}

#[test]
fn compose_transform_context_runs_inner_before_outer() {
    let inner: TransformContext = Arc::new(|mut messages: Vec<AgentMessage>| {
        Box::pin(async move {
            messages.push(AgentMessage::user_text("inner"));
            messages
        })
    });
    let outer: TransformContext = Arc::new(|mut messages: Vec<AgentMessage>| {
        Box::pin(async move {
            messages.push(AgentMessage::user_text("outer"));
            messages
        })
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let out = runtime.block_on(compose_transform_context(inner, outer)(Vec::new()));
    assert_eq!(
        out,
        vec![
            AgentMessage::user_text("inner"),
            AgentMessage::user_text("outer")
        ],
        "内层先变换、外层后追加"
    );
}
