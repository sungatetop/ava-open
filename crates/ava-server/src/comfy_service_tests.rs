//! `comfy_service` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use base64::engine::general_purpose::STANDARD as B64;
use serial_test::serial;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_comfy_service_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_service(tag: &str) -> (ComfyService, PathBuf) {
    let root = temp_root(tag);
    let settings = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let secrets = Arc::new(Mutex::new(SecretStore::new(&root).unwrap()));
    (ComfyService::new(&root, settings, secrets), root)
}

#[test]
#[serial]
fn connection_defaults_and_token_update() {
    let (service, root) = test_service("conn");
    let conn = service.connection();
    assert_eq!(conn["enabled"], false);
    assert_eq!(conn["base_url"], "http://127.0.0.1:8188");
    assert_eq!(conn["has_token"], false);

    let updated = service
        .update_connection(&json!({
            "enabled": true,
            "base_url": "http://192.168.1.10:8188/",
            "token": "sk-x"
        }))
        .unwrap();
    assert_eq!(updated["enabled"], true);
    assert_eq!(updated["base_url"], "http://192.168.1.10:8188");
    assert_eq!(updated["has_token"], true);
    assert_eq!(service.token().as_deref(), Some("sk-x"));

    // 哨兵保持既有 token；空串清除。
    service
        .update_connection(&json!({ "token": "__masked__" }))
        .unwrap();
    assert_eq!(service.token().as_deref(), Some("sk-x"));
    service.update_connection(&json!({ "token": "" })).unwrap();
    assert_eq!(service.token(), None);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[serial]
fn enable_table_and_delete_roundtrip() {
    let (service, root) = test_service("enable");
    let wf = service.root.join("workflows");
    std::fs::create_dir_all(&wf).unwrap();
    std::fs::write(wf.join("demo.json"), json!({"1": {}}).to_string()).unwrap();

    assert!(service.enabled_names().is_empty());
    service.set_tool_enabled("demo", true).unwrap();
    assert_eq!(service.enabled_names(), vec!["demo".to_string()]);
    // 幂等关闭：表项移除。
    service.set_tool_enabled("demo", false).unwrap();
    assert!(service.enabled_names().is_empty());
    // 不存在的工作流报错。
    assert!(service.set_tool_enabled("nope", true).is_err());
    assert!(service.delete_workflow("nope").is_err());

    service.set_tool_enabled("demo", true).unwrap();
    service.delete_workflow("demo").unwrap();
    assert!(!service.workflow_path("demo").exists());
    assert!(service.enabled_names().is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn list_workflows_reports_catalog_and_flags() {
    let (service, root) = test_service("list");
    let wf = service.root.join("workflows");
    std::fs::create_dir_all(&wf).unwrap();
    std::fs::write(
        wf.join("img2img.json"),
        json!({
            "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}},
            "10": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["2", 0], "latent_image": ["9", 0]}},
            "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "a red apple on a wooden table"}},
            "11": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t", "images": ["10", 0]}}
        })
        .to_string(),
    )
    .unwrap();

    let listing = service.list_workflows().await.unwrap();
    let items = listing["workflows"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item["name"], "img2img");
    assert_eq!(item["modality"], "image");
    assert_eq!(item["enabled_as_tool"], false);
    assert_eq!(item["has_seed"], true);
    let params = item["params"].as_array().unwrap();
    // 目录含图片槽位 + 种子 + 长文本 prompt（object_info 不可达仅缺枚举值域）。
    let kinds: Vec<&str> = params.iter().filter_map(|p| p["kind"].as_str()).collect();
    assert!(kinds.contains(&"image"));
    assert!(kinds.contains(&"seed"));
    assert!(kinds.contains(&"text"));

    service.set_tool_enabled("img2img", true).unwrap();
    let listing = service.list_workflows().await.unwrap();
    assert_eq!(listing["workflows"][0]["enabled_as_tool"], true);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[serial]
fn run_request_from_json_parses_full_body() {
    let png = B64.encode(b"png-bytes");
    let body = json!({
        "prompt": "a cat",
        "seed": 42,
        "width": 512,
        "height": 768,
        "images": [
            {"name": "image_2", "path": "C:/tmp/ref.png"},
            {"data": png, "filename": "u.png"}
        ],
        "video": "C:/tmp/v.mp4",
        "audio": {"path": "C:/tmp/a.wav"},
        "params": [{"name": "Duration", "value": 6.5}],
        "overrides": {"21.aspect_ratio": "9:16"}
    });
    let request = run_request_from_json(&body).unwrap();
    assert_eq!(request.prompt.as_deref(), Some("a cat"));
    assert_eq!(request.seed, Some(42));
    assert_eq!(request.width, Some(512));
    assert_eq!(request.height, Some(768));
    assert_eq!(request.images.len(), 2);
    assert!(matches!(
        &request.images[0],
        NamedMedia { slot: Some(name), media: MediaInput::Path(_) } if name == "image_2"
    ));
    assert!(matches!(
        &request.images[1],
        NamedMedia { slot: None, media: MediaInput::Bytes { filename, .. } } if filename == "u.png"
    ));
    assert!(matches!(request.video, Some(MediaInput::Path(_))));
    assert!(matches!(request.audio, Some(MediaInput::Path(_))));
    assert_eq!(request.params[0].name, "Duration");
    assert_eq!(request.params[0].value, json!(6.5));
    assert_eq!(
        request.overrides.get("21.aspect_ratio"),
        Some(&json!("9:16"))
    );
}

#[test]
#[serial]
fn run_request_from_json_coerces_string_numbers() {
    let request = run_request_from_json(&json!({
        "prompt": "a cat",
        "seed": "42",
        "width": "512",
        "height": "768"
    }))
    .unwrap();
    assert_eq!(
        request,
        RunRequest {
            prompt: Some("a cat".into()),
            seed: Some(42),
            width: Some(512),
            height: Some(768),
            ..RunRequest::default()
        }
    );
}

#[test]
#[serial]
fn run_request_from_json_keeps_defaults_when_keys_absent() {
    let request = run_request_from_json(&json!({})).unwrap();
    assert_eq!(request, RunRequest::default());
}

#[test]
#[serial]
fn run_request_from_json_rejects_type_mismatch_with_path_style() {
    // 字符串非数字：不静默丢参，报错带期望与实际。
    let err = run_request_from_json(&json!({"seed": "abc"})).unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `seed` 期望非负整数，收到 \"abc\"（string）"),
        "{err}"
    );
    // 负数字符串：非负整数校验失败，文案显示调用方实参原文。
    let err = run_request_from_json(&json!({"seed": "-5"})).unwrap_err();
    assert!(err.to_string().contains("收到 \"-5\"（string）"), "{err}");
    // 布尔当宽度。
    let err = run_request_from_json(&json!({"width": true})).unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `width` 期望非负整数，收到 true（boolean）"),
        "{err}"
    );
    // prompt 非字符串。
    let err = run_request_from_json(&json!({"prompt": 42})).unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `prompt` 期望字符串，收到 42（number）"),
        "{err}"
    );
    // 容器字段类型错。
    let err = run_request_from_json(&json!({"images": "C:/x.png"})).unwrap_err();
    assert!(err.to_string().contains("参数 `images` 期望数组"), "{err}");
    let err = run_request_from_json(&json!({"params": {}})).unwrap_err();
    assert!(err.to_string().contains("参数 `params` 期望数组"), "{err}");
    let err = run_request_from_json(&json!({"overrides": []})).unwrap_err();
    assert!(
        err.to_string().contains("参数 `overrides` 期望对象"),
        "{err}"
    );
    // images 条目 name 非字符串。
    let err =
        run_request_from_json(&json!({"images": [{"name": 1, "path": "C:/x.png"}]})).unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `images[].name` 期望字符串，收到 1（number）"),
        "{err}"
    );
}

#[test]
#[serial]
fn run_request_from_json_rejects_bad_media_and_params() {
    assert!(run_request_from_json(&json!([])).is_err());
    assert!(run_request_from_json(&json!({"images": [1]})).is_err());
    assert!(run_request_from_json(&json!({"images": [{"data": "!!"}]})).is_err());
    assert!(run_request_from_json(&json!({"params": [{"value": 1}]})).is_err());
    assert!(run_request_from_json(&json!({"params": [{"name": "x"}]})).is_err());
}

/// 工具/HTTP 面投影须携带产物字节数与总耗时（阶段 4a 元数据补全）。
#[test]
#[serial]
fn run_result_projection_includes_bytes_and_elapsed() {
    let result = ava_comfy::RunResult {
        prompt_id: "pid-1".into(),
        elapsed_secs: 73,
        outputs: vec![ava_comfy::ArchivedOutput {
            kind: OutputKind::Video,
            path: PathBuf::from("C:/tmp/pid-1_v.mp4"),
            bytes: 5_242_880,
        }],
    };
    let value = run_result_to_value(result);
    assert_eq!(value["prompt_id"], json!("pid-1"));
    assert_eq!(value["elapsed_secs"], json!(73));
    assert_eq!(value["outputs"][0]["kind"], json!("video"));
    assert_eq!(value["outputs"][0]["bytes"], json!(5_242_880));
    assert_eq!(value["outputs"][0]["path"], json!("C:/tmp/pid-1_v.mp4"));
}
