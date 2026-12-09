//! `comfy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

fn config(workflow: Option<&str>) -> ComfyNodeConfig {
    ComfyNodeConfig {
        workflow: workflow.map(String::from),
        ..Default::default()
    }
}

#[test]
fn connected_number_unwraps_family_outputs() {
    let mk = |inputs: Value| json!({ "inputs": inputs });
    // 数字直取。
    assert_eq!(
        connected_number(&mk(json!({ "seed": 42 })), "seed"),
        Some(42)
    );
    // 字符串解析。
    assert_eq!(
        connected_number(&mk(json!({ "seed": "42" })), "seed"),
        Some(42)
    );
    // 家族解包：assign 输出 {value} / 文本 {content}。
    assert_eq!(
        connected_number(
            &mk(json!({ "seed": { "value": 7, "__matched_port": "value" } })),
            "seed"
        ),
        Some(7)
    );
    assert_eq!(
        connected_number(&mk(json!({ "width": { "content": "512" } })), "width"),
        Some(512)
    );
    // 显式 null / 缺端口 / 非数值 = 未提供。
    assert_eq!(
        connected_number(&mk(json!({ "seed": Value::Null })), "seed"),
        None
    );
    assert_eq!(connected_number(&mk(json!({})), "seed"), None);
    assert_eq!(
        connected_number(&mk(json!({ "seed": "abc" })), "seed"),
        None
    );
}

#[test]
fn run_body_prefers_connected_values() {
    let pool = HashMap::new();
    let input = json!({ "inputs": {
        "prompt": { "text": "connected prompt", "__matched_port": "text" },
        "seed": 123,
        "image": { "output": "/ws/a.png", "__matched_port": "output" },
    } });
    let cfg = ComfyNodeConfig {
        prompt: Some("form prompt".to_string()),
        seed: Some(999),
        width: Some(640),
        height: Some(480),
        ..config(Some("wf"))
    };

    let body = run_body(&cfg, &input, &pool).unwrap();
    // 连线 prompt/seed/image 覆盖 config；config 宽高兜底。
    assert_eq!(body["prompt"], json!("connected prompt"));
    assert_eq!(body["seed"], json!(123));
    assert_eq!(body["width"], json!(640));
    assert_eq!(body["height"], json!(480));
    assert_eq!(body["images"], json!([{ "path": "/ws/a.png" }]));
    assert!(body.get("params").is_none());
}

#[test]
fn run_body_renders_template_and_params() {
    let pool = HashMap::from([("llm_1".to_string(), json!({ "text": "a cat" }))]);
    let input = json!({ "inputs": {} });
    let cfg = ComfyNodeConfig {
        prompt: Some("draw {{#llm_1.text#}} now".to_string()),
        params: serde_json::from_value(json!({ "steps": 25, "sampler": "euler" })).unwrap(),
        ..Default::default()
    };

    let body = run_body(&cfg, &input, &pool).unwrap();
    assert_eq!(body["prompt"], json!("draw a cat now"));
    assert_eq!(
        body["params"],
        json!([{ "name": "steps", "value": 25 }, { "name": "sampler", "value": "euler" }])
    );
}

#[test]
fn run_body_rejects_partial_dimensions() {
    let pool = HashMap::new();
    let input = json!({ "inputs": {} });
    let cfg = ComfyNodeConfig {
        width: Some(640),
        ..config(None)
    };
    let err = run_body(&cfg, &input, &pool).unwrap_err();
    assert!(err.contains("width 与 height 须同时提供"));
}

#[test]
fn run_body_named_params_connected_overrides_config() {
    let pool = HashMap::new();
    // 具名参数端口 steps（目录参数）连线注入；bool 标量直取；
    // 标准端口与 null 值端口跳过。
    let input = json!({ "inputs": {
        "steps": 30,
        "sampler": { "value": "euler", "__matched_port": "value" },
        "restore": true,
        "empty_port": Value::Null,
        "prompt": { "text": "p", "__matched_port": "text" },
    } });
    let cfg = ComfyNodeConfig {
        params: serde_json::from_value(json!({ "steps": 25, "batch": 2 })).unwrap(),
        ..config(None)
    };

    let body = run_body(&cfg, &input, &pool).unwrap();
    // 连线值覆盖 config.params 同名（25 → 30），config 独有名保留。
    assert_eq!(
        body["params"],
        json!([
            { "name": "steps", "value": 30 },
            { "name": "batch", "value": 2 },
            { "name": "sampler", "value": "euler" },
            { "name": "restore", "value": true },
        ])
    );
}

#[test]
fn run_body_routes_named_media_slots() {
    let pool = HashMap::new();
    // 多图定向注入：image_2/image_3 各连线（创作家族产物形状经
    // __matched_port 解包，文件节点形状经 output 键解包）；
    // video/audio 分流到单媒体字段；裸字符串直取。
    let input = json!({ "inputs": {
        "image_2": { "image_path": "/ws/a.png", "image_url": "https://x", "__matched_port": "image_path" },
        "image_3": { "output": "/ws/b.png", "__matched_port": "output" },
        "video": { "value": "/ws/v.mp4", "__matched_port": "value" },
        "audio": "/ws/a.wav",
    } });
    let body = run_body(&config(Some("wf")), &input, &pool).unwrap();
    assert_eq!(
        body["images"],
        json!([
            { "name": "image_2", "path": "/ws/a.png" },
            { "name": "image_3", "path": "/ws/b.png" },
        ])
    );
    assert_eq!(body["video"], json!({ "path": "/ws/v.mp4" }));
    assert_eq!(body["audio"], json!({ "path": "/ws/a.wav" }));
    assert!(body.get("params").is_none());

    // 非 `image_N` 形态未知名走标量 params（未知名由执行期按目录校验）；
    // 非字符串连线值不入媒体通道。
    let input = json!({ "inputs": { "steps": 30, "image_x": "v", "image_4": 42 } });
    let body = run_body(&config(Some("wf")), &input, &pool).unwrap();
    assert_eq!(
        body["params"],
        json!([{ "name": "steps", "value": 30 }, { "name": "image_x", "value": "v" }])
    );
    assert!(body.get("images").is_none());
}

#[test]
fn run_body_rejects_media_param_in_config() {
    let pool = HashMap::new();
    let input = json!({ "inputs": {} });
    let cfg = ComfyNodeConfig {
        params: serde_json::from_value(json!({ "steps": 25, "image_2": "/x.png" })).unwrap(),
        ..config(None)
    };
    let err = run_body(&cfg, &input, &pool).unwrap_err();
    assert!(err.contains("image_2") && err.contains("媒体输入"));
}

#[test]
fn comfy_output_shape_by_first_output_kind() {
    // 图片产物：便捷键 image_path + __matched_port 指向它。
    let image = json!({
        "prompt_id": "p1",
        "outputs": [{ "kind": "image", "path": "/art/a.png" }],
    });
    let out = comfy_output(&image);
    assert_eq!(
        out["outputs"],
        json!([{ "kind": "image", "path": "/art/a.png" }])
    );
    assert_eq!(out["prompt_id"], json!("p1"));
    assert_eq!(out["image_path"], json!("/art/a.png"));
    assert_eq!(out["__matched_port"], json!("image_path"));

    // 视频/音频产物：便捷键随 kind 切换。
    let video =
        json!({ "prompt_id": "p2", "outputs": [{ "kind": "video", "path": "/art/v.mp4" }] });
    assert_eq!(comfy_output(&video)["__matched_port"], json!("video_path"));
    let audio =
        json!({ "prompt_id": "p3", "outputs": [{ "kind": "audio", "path": "/art/a.mp3" }] });
    assert_eq!(comfy_output(&audio)["__matched_port"], json!("audio_path"));

    // 无产物：仅 outputs + prompt_id，__matched_port 回退 outputs。
    let empty = json!({ "prompt_id": "p4", "outputs": [] });
    let out = comfy_output(&empty);
    assert_eq!(out["__matched_port"], json!("outputs"));
    assert!(out.get("image_path").is_none());
}
