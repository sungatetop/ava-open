//! 真实实例集成测试（需要本机 ComfyUI，默认 `http://127.0.0.1:8188`，可用
//! `AVA_COMFY_BASE` 覆盖）。
//!
//! 注意：辅助函数保持无 panic（返回 `Result`/`Option`），unwrap 只出现在
//! `#[tokio::test]` 函数体内（clippy `allow-*-in-tests` 仅识别测试函数体）。
//!
//! 运行：`cargo test -p ava-comfy --test live_instance -- --ignored --nocapture`

use ava_comfy::{
    run_workflow, terminal_status, ComfyClient, ComfyConfig, ComfyError, MediaInput, NamedMedia,
    RunRequest, TerminalStatus,
};
use serde_json::{json, Value};
use std::path::PathBuf;

fn base_url() -> String {
    std::env::var("AVA_COMFY_BASE").unwrap_or_else(|_| "http://127.0.0.1:8188".into())
}

fn make_client() -> Result<ComfyClient, ComfyError> {
    ComfyClient::new(ComfyConfig::new(base_url()))
}

fn artifacts_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_comfy_it_{tag}_{}", std::process::id()))
}

const PNG_1PX_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn system_stats_reports_version() {
    let stats = make_client().unwrap().system_stats().await.unwrap();
    assert!(
        stats["system"]["comfyui_version"].as_str().is_some(),
        "system_stats 缺少 comfyui_version: {stats}"
    );
}

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn discovery_lists_and_reads_instance_workflows() {
    let client = make_client().unwrap();
    let list = client.list_instance_workflows().await.unwrap();
    assert!(!list.is_empty(), "实例工作流列表为空");
    let first = &list[0];
    let value = client.read_instance_workflow(&first.path).await.unwrap();
    assert!(value.is_object(), "读取到的工作流不是 JSON 对象");
}

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn submit_rejects_unknown_checkpoint_with_node_errors() {
    let graph = json!({
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "no_such_ckpt.safetensors"}}
    });
    let err = make_client().unwrap().submit(&graph).await.unwrap_err();
    assert!(
        matches!(err, ComfyError::SubmitRejected { .. }),
        "expected SubmitRejected, got {err}"
    );
}

/// 最小文生图 graph（校验过的契约形态，实验 T2 同款）。
fn text2img_graph(ckpt: &str) -> Value {
    json!({
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": ckpt}},
        "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "a red apple on a table", "clip": ["1", 1]}},
        "3": {"class_type": "EmptyLatentImage", "inputs": {"width": 512, "height": 512, "batch_size": 1}},
        "4": {"class_type": "KSampler", "inputs": {"seed": 42, "steps": 4, "cfg": 1.5, "sampler_name": "euler", "scheduler": "simple", "denoise": 1.0, "model": ["1", 0], "positive": ["2", 0], "negative": ["2", 0], "latent_image": ["3", 0]}},
        "5": {"class_type": "VAEDecode", "inputs": {"samples": ["4", 0], "vae": ["1", 2]}},
        "6": {"class_type": "SaveImage", "inputs": {"filename_prefix": "ava_comfy_test", "images": ["5", 0]}}
    })
}

/// 从 object_info 选一个可用 checkpoint（优先含 text encoder 的完整模型）。
fn pick_checkpoint(object_info: &Value) -> Option<String> {
    let ckpts =
        object_info["CheckpointLoaderSimple"]["input"]["required"]["ckpt_name"][0].as_array()?;
    let pick = |needle: &str| {
        ckpts
            .iter()
            .find(|c| {
                c.as_str()
                    .is_some_and(|s| s.to_lowercase().contains(needle))
            })
            .and_then(Value::as_str)
    };
    pick("v1-5")
        .or_else(|| pick("turbo"))
        .or_else(|| pick("pruned"))
        .or_else(|| ckpts.first().and_then(Value::as_str))
        .map(str::to_string)
}

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn full_run_text_to_image_with_archive() {
    let client = make_client().unwrap();
    let object_info = client.object_info().await.unwrap();
    let ckpt = pick_checkpoint(&object_info)
        .expect("object_info 缺少 CheckpointLoaderSimple.ckpt_name 枚举");
    let request = RunRequest {
        prompt: Some("a red apple on a wooden table".into()),
        seed: Some(42),
        ..Default::default()
    };
    let dir = artifacts_root("t2i");
    let result = run_workflow(&client, text2img_graph(&ckpt), request, &dir, None)
        .await
        .unwrap();
    assert!(!result.outputs.is_empty(), "执行成功但无归档产物");
    for out in &result.outputs {
        assert!(out.path.exists(), "归档文件不存在: {}", out.path.display());
        assert!(std::fs::metadata(&out.path).unwrap().len() > 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn image_upload_passthrough_run() {
    use base64::Engine;
    let client = make_client().unwrap();
    let png = base64::engine::general_purpose::STANDARD
        .decode(PNG_1PX_B64)
        .unwrap();
    let graph = json!({
        "1": {"class_type": "LoadImage", "inputs": {"image": "placeholder.png"}},
        "2": {"class_type": "SaveImage", "inputs": {"filename_prefix": "ava_comfy_up", "images": ["1", 0]}}
    });
    let request = RunRequest {
        images: vec![NamedMedia::unnamed(MediaInput::Bytes {
            data: png,
            filename: "ava_comfy_test.png".into(),
        })],
        ..Default::default()
    };
    let dir = artifacts_root("img");
    let result = run_workflow(&client, graph, request, &dir, None).await.unwrap();
    assert!(!result.outputs.is_empty(), "上传直通执行无产物");
    assert!(result.outputs[0].path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn history_terminal_detection_on_live_entry() {
    // 验证解析层与真实数据形状兼容：提交后轮询应观测到 success 终态。
    let client = make_client().unwrap();
    let object_info = client.object_info().await.unwrap();
    let ckpt = pick_checkpoint(&object_info)
        .expect("object_info 缺少 CheckpointLoaderSimple.ckpt_name 枚举");
    let prompt_id = client.submit(&text2img_graph(&ckpt)).await.unwrap();
    let mut seen = false;
    for _ in 0..600 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if let Some(entry) = client.history(&prompt_id).await.unwrap() {
            if terminal_status(&entry) == Some(TerminalStatus::Success) {
                seen = true;
                break;
            }
        }
    }
    assert!(seen, "600s 内未观测到 success 终态");
}
