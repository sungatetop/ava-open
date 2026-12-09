//! `comfy_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::app_settings::AppSettings;
use crate::secrets::SecretStore;
use ava_harness::tool::ToolPartial;
use serial_test::serial;
use std::path::PathBuf;
use std::sync::Mutex;

/// 空进度回调（owned Arc 形态，对齐 `ToolProgressFn`）。
fn noop_update() -> ToolProgressFn {
    Arc::new(|_: ToolPartial| {})
}

fn test_service(tag: &str) -> (ComfyService, PathBuf) {
    let dir = std::env::temp_dir().join(format!("ava_comfy_tools_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = AppSettings::new(&dir, crate::seat::SeatSlot::new());
    let secrets = Arc::new(Mutex::new(SecretStore::new(&dir).unwrap()));
    (ComfyService::new(&dir, settings, secrets), dir)
}

#[tokio::test]
async fn list_tool_reports_enabled_workflows_only() {
    let (service, root) = test_service("list");
    let wf = service.workflows_dir();
    std::fs::create_dir_all(&wf).unwrap();
    for name in ["alpha", "beta"] {
        std::fs::write(
            wf.join(format!("{name}.json")),
            json!({
                "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}},
                "10": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["2", 0], "latent_image": ["9", 0]}},
                "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "a red apple on a wooden table"}},
                "11": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t", "images": ["10", 0]}}
            })
            .to_string(),
        )
        .unwrap();
    }
    service.set_tool_enabled("alpha", true).unwrap();
    service
        .update_connection(&json!({ "enabled": true }))
        .unwrap();

    let tool = ComfyListTool {
        service: service.clone(),
    };
    let call = ToolCall {
        id: "t1".into(),
        name: "comfy_list_workflows".into(),
        arguments: json!({}),
    };
    let result = tool
        .execute(&call, &CancellationToken::new(), noop_update())
        .await
        .unwrap();
    let workflows = result.details["workflows"].as_array().unwrap();
    assert_eq!(workflows.len(), 1, "仅已启用工作流进入 Agent 面");
    assert_eq!(workflows[0]["name"], "alpha");
    // 摘要投影：不含参数明细（params 数组不外露），仅能力位 + 参数计数。
    assert!(workflows[0].get("params").is_none(), "摘要不含 params 明细");
    assert_eq!(workflows[0]["media_slots"].as_array().unwrap().len(), 1);
    assert_eq!(
        workflows[0]["param_count"], 2,
        "标量参数 = seed + prompt 文本"
    );
    for key in [
        "name",
        "modality",
        "media_slots",
        "has_prompt",
        "has_seed",
        "has_size",
        "has_video_input",
        "has_audio_input",
        "param_count",
    ] {
        assert!(workflows[0].get(key).is_some(), "摘要缺键 {key}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn list_tool_fails_when_disabled() {
    let (service, root) = test_service("disabled");
    let tool = ComfyListTool {
        service: service.clone(),
    };
    let call = ToolCall {
        id: "t1".into(),
        name: "comfy_list_workflows".into(),
        arguments: json!({}),
    };
    let err = tool
        .execute(&call, &CancellationToken::new(), noop_update())
        .await
        .unwrap_err();
    assert!(err.message.contains("未启用"));
    let _ = std::fs::remove_dir_all(root);
}

/// 写入样例工作流（LoadImage + KSampler(seed) + CLIPTextEncode + SaveImage）。
fn write_sample_workflow(service: &ComfyService, name: &str) {
    let wf = service.workflows_dir();
    std::fs::create_dir_all(&wf).unwrap();
    std::fs::write(
        wf.join(format!("{name}.json")),
        json!({
            "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}},
            "10": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["2", 0], "latent_image": ["9", 0]}},
            "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "a red apple on a wooden table"}},
            "11": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t", "images": ["10", 0]}}
        })
        .to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn get_tool_returns_full_param_catalog() {
    let (service, root) = test_service("get");
    write_sample_workflow(&service, "alpha");
    service.set_tool_enabled("alpha", true).unwrap();
    service
        .update_connection(&json!({ "enabled": true }))
        .unwrap();

    let tool = ComfyGetTool {
        service: service.clone(),
    };
    let call = ToolCall {
        id: "t1".into(),
        name: "comfy_get_workflow".into(),
        arguments: json!({"workflow": "alpha"}),
    };
    let result = tool
        .execute(&call, &CancellationToken::new(), noop_update())
        .await
        .unwrap();
    let detail = &result.details;
    assert_eq!(detail["name"], "alpha");
    // 详情 = 摘要字段 + 完整参数目录。
    assert_eq!(detail["param_count"], 2);
    assert_eq!(detail["media_slots"].as_array().unwrap().len(), 1);
    let params = detail["params"].as_array().unwrap();
    assert_eq!(params.len(), 2, "seed + prompt 文本，媒体槽位不进目录");
    let seed = params
        .iter()
        .find(|p| p["name"] == "seed")
        .expect("seed 参数在目录中");
    assert_eq!(seed["name"], "seed");
    assert_eq!(seed["kind"], "seed");
    assert!(
        ["name", "kind", "default", "options", "min", "max"]
            .iter()
            .all(|k| seed.get(*k).is_some()),
        "参数明细键齐备: {seed:?}"
    );
    assert!(
        seed.get("node_id").is_none() && seed.get("field").is_none(),
        "内部寻址字段不外露: {seed:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn get_tool_reports_unknown_and_unenabled_with_available_names() {
    let (service, root) = test_service("get_err");
    write_sample_workflow(&service, "alpha");
    write_sample_workflow(&service, "beta");
    service.set_tool_enabled("beta", true).unwrap();
    service
        .update_connection(&json!({ "enabled": true }))
        .unwrap();
    let tool = ComfyGetTool {
        service: service.clone(),
    };
    let cancel = CancellationToken::new();

    // 缺 workflow 名。
    let call = ToolCall {
        id: "t1".into(),
        name: "comfy_get_workflow".into(),
        arguments: json!({}),
    };
    let err = tool
        .execute(&call, &cancel, noop_update())
        .await
        .unwrap_err();
    assert!(err.message.contains("workflow is required"));

    // 不存在：报错列出库中可用名。
    let call = ToolCall {
        id: "t2".into(),
        name: "comfy_get_workflow".into(),
        arguments: json!({"workflow": "nope"}),
    };
    let err = tool
        .execute(&call, &cancel, noop_update())
        .await
        .unwrap_err();
    assert!(
        err.message.contains("不存在") && err.message.contains("alpha"),
        "{err:?}"
    );

    // 存在但未启用：报错列出已启用名。
    let call = ToolCall {
        id: "t3".into(),
        name: "comfy_get_workflow".into(),
        arguments: json!({"workflow": "alpha"}),
    };
    let err = tool
        .execute(&call, &cancel, noop_update())
        .await
        .unwrap_err();
    assert!(
        err.message.contains("未启用") && err.message.contains("beta"),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn run_tool_requires_workflow_and_gates_enabled() {
    let (service, root) = test_service("run");
    let tool = ComfyRunTool {
        service: service.clone(),
        vision: false,
    };
    let cancel = CancellationToken::new();
    // 缺 workflow 名。
    let call = ToolCall {
        id: "t1".into(),
        name: "comfy_run_workflow".into(),
        arguments: json!({}),
    };
    let err = tool
        .execute(&call, &cancel, noop_update())
        .await
        .unwrap_err();
    assert!(err.message.contains("workflow is required"));
    // 有名但工作流不存在（连接本机默认地址会失败，错误信息含不存在或连接失败）。
    service
        .update_connection(&json!({ "enabled": true }))
        .unwrap();
    let call = ToolCall {
        id: "t2".into(),
        name: "comfy_run_workflow".into(),
        arguments: json!({"workflow": "nope", "overrides": {"1.x": 1}}),
    };
    let err = tool
        .execute(&call, &cancel, noop_update())
        .await
        .unwrap_err();
    assert!(err.message.contains("不存在") || err.message.contains("连接失败"));
    let _ = std::fs::remove_dir_all(root);
}

/// 8 字节 PNG 签名 + IHDR 头部（足以通过 magic bytes 校验）。
const PNG_BYTES: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
];

#[test]
#[serial]
fn first_image_data_url_encodes_png_output() {
    let dir = std::env::temp_dir().join(format!("ava_comfy_tools_img_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.png");
    std::fs::write(&path, PNG_BYTES).unwrap();

    let run_result = json!({
        "prompt_id": "p1",
        "outputs": [
            {"kind": "video", "path": dir.join("out.mp4").display().to_string()},
            {"kind": "image", "path": path.display().to_string()}
        ]
    });
    let data_url = first_image_data_url(&run_result).expect("image output attached");
    assert!(data_url.starts_with("data:image/png;base64,"), "{data_url}");
    assert_eq!(
        data_url,
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(PNG_BYTES)
        )
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn first_image_data_url_degrades_gracefully() {
    // 无 image 产物。
    let run_result = json!({"prompt_id": "p", "outputs": [{"kind": "video", "path": "x.mp4"}]});
    assert_eq!(first_image_data_url(&run_result), None);
    // 空 outputs / 缺字段。
    assert_eq!(first_image_data_url(&json!({"prompt_id": "p"})), None);
    // 文件不存在。
    let missing = json!({"outputs": [{"kind": "image", "path": "Z:/nope/missing.png"}]});
    assert_eq!(first_image_data_url(&missing), None);
    // 非图片字节（伪造扩展名）。
    let dir = std::env::temp_dir().join(format!("ava_comfy_tools_fake_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fake.png");
    std::fs::write(&path, b"not an image").unwrap();
    let fake = json!({"outputs": [{"kind": "image", "path": path.display().to_string()}]});
    assert_eq!(first_image_data_url(&fake), None);
    let _ = std::fs::remove_dir_all(&dir);
}
