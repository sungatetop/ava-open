//! 全量 roundtrip 集成测试（需要本机 ComfyUI，`AVA_COMFY_BASE` 可覆盖实例地址）。
//!
//! 产品路径全部走 ava-comfy：发现实例工作流 → 读取 UI → `ui_to_api` 转换 →
//! `import_workflow` 落盘 → `scan_workflows_dir` 建模 → `run_named` 真实执行。
//! Python 不参与任何环节。
//!
//! 运行：`cargo test -p ava-comfy --test live_roundtrip -- --ignored --nocapture`
//!
//! 注意：辅助函数保持无 panic（返回 `Result`/`Option`），unwrap 只出现在
//! `#[tokio::test]` 函数体内（clippy `allow-*-in-tests` 仅识别测试函数体）。

use std::path::PathBuf;

use ava_comfy::{
    detect_format, import_workflow, run_named, scan_workflows_dir, ui_to_api, ComfyClient,
    ComfyConfig, ComfyError, MediaInput, ModelModality, NamedMedia, RunRequest, WorkflowFormat,
};
use serde_json::Value;

fn base_url() -> String {
    std::env::var("AVA_COMFY_BASE").unwrap_or_else(|_| "http://127.0.0.1:8188".into())
}

fn make_client() -> Result<ComfyClient, ComfyError> {
    ComfyClient::new(ComfyConfig::new(base_url()))
}

fn artifacts_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_comfy_rt_{tag}_{}", std::process::id()))
}

/// 真实输入图片（3D 卡通职业女性头像，黑底）。
fn ava_image() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/report/media/Ava.png")
}

/// 实例 UI 工作流名（去目录与 `.json`）。
fn workflow_stem(path: &str) -> String {
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_end_matches(".json")
        .to_string()
}

/// 从实例读取全部 UI 工作流并转换、导入、扫描（返回模型名清单）。
async fn discover_convert_import_all(
    client: &ComfyClient,
    workflows_dir: &std::path::Path,
) -> Result<Vec<String>, ComfyError> {
    let object_info = client.object_info().await?;
    let list = client.list_instance_workflows().await?;
    let mut imported = Vec::new();
    for entry in &list {
        let stem = workflow_stem(&entry.path);
        if stem == ".index" {
            continue;
        }
        let ui = client.read_instance_workflow(&entry.path).await?;
        assert_eq!(
            detect_format(&ui),
            WorkflowFormat::Ui,
            "{stem} 应为 UI 格式"
        );
        let api = ui_to_api(&ui, &object_info)?;
        import_workflow(workflows_dir, &stem, &api)?;
        imported.push(stem);
    }
    imported.sort();
    Ok(imported)
}

/// 按 stem 从扫描结果取模型条目。
fn model_of<'a>(
    models: &'a [ava_comfy::ComfyWorkflowModel],
    stem: &str,
) -> Option<&'a ava_comfy::ComfyWorkflowModel> {
    models.iter().find(|m| m.name == stem)
}

#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn roundtrip_all_instance_workflows_convert_import_scan() {
    let client = make_client().unwrap();
    let dir = artifacts_root("wf");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let imported = discover_convert_import_all(&client, &dir).await.unwrap();
    assert!(
        imported.len() >= 15,
        "实例可转换工作流数量异常: {} ({imported:?})",
        imported.len()
    );
    assert!(imported.contains(&"video_minimax_h3_i2v".to_string()));
    assert!(imported.contains(&"image_z_image_turbo".to_string()));

    let models = scan_workflows_dir(&dir).unwrap();
    assert_eq!(models.len(), imported.len(), "扫描数与导入数应一致");
    for stem in &imported {
        let model = model_of(&models, stem).unwrap_or_else(|| panic!("扫描缺 {stem}"));
        // 仅断言前缀语义明确的模态；其余（如 LLM-Workflow）不做限定。
        if let Some(expected) = stem
            .starts_with("video_")
            .then_some(ModelModality::Video)
            .or_else(|| stem.starts_with("audio_").then_some(ModelModality::Audio))
        {
            assert_eq!(model.modality, expected, "{stem} 模态不符");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 快速真实执行：z-image turbo 文生图（无特殊输入依赖）。
#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn real_run_image_turbo_t2i() {
    let client = make_client().unwrap();
    let dir = artifacts_root("t2i");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    discover_convert_import_all(&client, &dir).await.unwrap();

    let models = scan_workflows_dir(&dir).unwrap();
    let model = model_of(&models, "image_z_image_turbo").expect("缺少 image_z_image_turbo");
    assert!(model.has_prompt, "z-image turbo 应识别到 prompt 注入点");
    assert!(model.has_seed, "z-image turbo 应识别到 seed");
    assert!(model.has_size, "z-image turbo 应识别到 latent 尺寸节点");

    let request = RunRequest {
        prompt: Some("a cute orange cat sitting on a windowsill, anime style".into()),
        seed: Some(42),
        width: Some(512),
        height: Some(512),
        ..Default::default()
    };
    let artifacts = artifacts_root("t2i_out");
    let result = run_named(&client, &dir, "image_z_image_turbo", request, &artifacts, None)
        .await
        .unwrap();
    assert!(
        result
            .outputs
            .iter()
            .any(|o| o.kind == ava_comfy::OutputKind::Image),
        "文生图执行无图片产物: {:?}",
        result.outputs
    );
    for out in &result.outputs {
        assert!(out.path.exists(), "归档文件不存在: {}", out.path.display());
        assert!(std::fs::metadata(&out.path).unwrap().len() > 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&artifacts);
}

/// 核心冒烟：H3 图生视频 + 真实图片（ Ava.png）经 `MediaInput::Path` 上传执行。
#[tokio::test]
#[ignore = "requires local ComfyUI instance"]
async fn real_run_h3_i2v_with_ava_image() {
    let client = make_client().unwrap();
    let dir = artifacts_root("h3");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    discover_convert_import_all(&client, &dir).await.unwrap();

    let models = scan_workflows_dir(&dir).unwrap();
    let model = model_of(&models, "video_minimax_h3_i2v").expect("缺少 video_minimax_h3_i2v");
    assert_eq!(model.modality, ModelModality::Video);
    assert!(model.image_input_count > 0, "H3 i2v 应识别到图片输入");
    assert!(model.has_seed, "H3 i2v 应识别到 seed");

    let request = RunRequest {
        seed: Some(42),
        images: vec![NamedMedia::unnamed(MediaInput::Path(ava_image()))],
        ..Default::default()
    };
    let artifacts = artifacts_root("h3_out");
    let result = run_named(&client, &dir, "video_minimax_h3_i2v", request, &artifacts, None)
        .await
        .unwrap();
    assert!(
        result
            .outputs
            .iter()
            .any(|o| o.kind == ava_comfy::OutputKind::Video),
        "H3 图生视频执行无视频产物: {:?}",
        result.outputs
    );
    for out in &result.outputs {
        assert!(out.path.exists(), "归档文件不存在: {}", out.path.display());
        assert!(std::fs::metadata(&out.path).unwrap().len() > 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&artifacts);
}

/// UI 格式不再被导入通道拒绝（经 ui_to_api 转换后可导入）——负例对照。
#[test]
fn ui_format_still_rejected_without_conversion() {
    let dir = artifacts_root("neg");
    let _ = std::fs::remove_dir_all(&dir);
    let ui: Value = serde_json::json!({"nodes": [], "links": []});
    let err = import_workflow(&dir, "x", &ui).unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
    let _ = std::fs::remove_dir_all(&dir);
}
