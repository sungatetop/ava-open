//! `creative` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

#[test]
fn connected_path_value_unwraps_family_outputs() {
    let mk = |inputs: Value| json!({ "inputs": inputs });

    // LLM 输出 {text} → 键序解包命中 text。
    let llm = mk(json!({ "prompt": { "text": "hello", "usage": {}, "__matched_port": "text" } }));
    assert_eq!(
        connected_path_value(&llm, "prompt").as_deref(),
        Some("hello")
    );
    // 资源节点输出 {output}。
    let file = mk(json!({ "image_path": { "output": "/ws/a.png", "__matched_port": "output" } }));
    assert_eq!(
        connected_path_value(&file, "image_path").as_deref(),
        Some("/ws/a.png")
    );
    // assign 输出 {value}。
    let assign = mk(json!({ "model_id": { "value": "gpt-x", "__matched_port": "value" } }));
    assert_eq!(
        connected_path_value(&assign, "model_id").as_deref(),
        Some("gpt-x")
    );
    // 文本/开始输出 {content}。
    let start = mk(json!({ "prompt": { "content": "Flow started", "__matched_port": "content" } }));
    assert_eq!(
        connected_path_value(&start, "prompt").as_deref(),
        Some("Flow started")
    );
    // 生成家族输出 {image_path}（端口同名键优先）。
    let gen = mk(
        json!({ "image_path": { "image_path": "/ws/gen.png", "image_url": "https://x", "__matched_port": "image_path" } }),
    );
    assert_eq!(
        connected_path_value(&gen, "image_path").as_deref(),
        Some("/ws/gen.png")
    );
    // 直连原始字符串。
    let raw = mk(json!({ "prompt": "direct" }));
    assert_eq!(
        connected_path_value(&raw, "prompt").as_deref(),
        Some("direct")
    );
    // 显式 null = 未提供。
    let null = mk(json!({ "prompt": Value::Null }));
    assert_eq!(connected_path_value(&null, "prompt"), None);
    // 缺端口 = 未提供。
    assert_eq!(connected_path_value(&mk(json!({})), "prompt"), None);
}

#[test]
fn render_or_connected_prefers_template() {
    let pool = HashMap::from([("llm_1".to_string(), json!({ "text": "tpl text" }))]);
    let input = json!({ "inputs": { "prompt": { "text": "connected" } } });

    // 模板渲染命中 → 优先于连线值。
    assert_eq!(
        render_or_connected(Some("{{#llm_1.text#}}"), &input, "prompt", &pool).as_deref(),
        Some("tpl text")
    );
    // 模板为空 → 回退连线值。
    assert_eq!(
        render_or_connected(Some(""), &input, "prompt", &pool).as_deref(),
        Some("connected")
    );
    // 无模板 → 连线值。
    assert_eq!(
        render_or_connected(None, &input, "prompt", &pool).as_deref(),
        Some("connected")
    );
    // 两者皆空 → None。
    let empty = json!({ "inputs": {} });
    assert_eq!(render_or_connected(None, &empty, "prompt", &pool), None);
}

#[test]
fn text_process_instruction_map() {
    assert!(text_process_instruction(Some("translate")).contains("翻译为中文"));
    assert!(text_process_instruction(Some("rewrite")).contains("重写"));
    assert!(text_process_instruction(Some("expand")).contains("扩写"));
    assert!(text_process_instruction(Some("compress")).contains("压缩"));
    assert!(text_process_instruction(Some("format")).contains("格式化排版"));
    // 未知/缺省 = 摘要。
    assert!(text_process_instruction(None).contains("摘要"));
    assert!(text_process_instruction(Some("unknown")).contains("摘要"));
}

#[test]
fn generation_output_shape_by_family() {
    let task = |local: Option<&str>, url: Option<&str>| ava_creative::CreativeTask {
        id: "t1".to_string(),
        provider: "dashscope".to_string(),
        model: "wanx-v1".to_string(),
        task_type: CreativeTaskType::TextToImage,
        status: CreativeStatus::Completed,
        progress: 100.0,
        result_url: url.map(String::from),
        result_text: None,
        local_path: local.map(String::from),
        prompt: String::new(),
    };

    // 图像族：image_path 为主端口 + image_url 旁路。
    let img = generation_output(
        CreativeTaskType::TextToImage,
        &task(Some("/ws/a.png"), Some("https://u")),
    );
    assert_eq!(img["image_path"], json!("/ws/a.png"));
    assert_eq!(img["image_url"], json!("https://u"));
    assert_eq!(img["__matched_port"], json!("image_path"));

    // 视频族。
    let vid = generation_output(
        CreativeTaskType::TextToVideo,
        &task(Some("/ws/v.mp4"), None),
    );
    assert_eq!(vid["video_path"], json!("/ws/v.mp4"));
    assert_eq!(vid["__matched_port"], json!("video_path"));

    // 音频族。
    let aud = generation_output(
        CreativeTaskType::TextToSpeech,
        &task(None, Some("https://au")),
    );
    assert_eq!(aud["audio_path"], json!("https://au"));
    assert_eq!(aud["__matched_port"], json!("audio_path"));
}
