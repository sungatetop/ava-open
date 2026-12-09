//! ava-comfy 多媒体输入完整示例：多图 / 视频 / 音频 / 尺寸参数。
//!
//! 完整产品路径：发现实例工作流 → `ui_to_api` 转换 → `import_workflow` 落盘 →
//! `run_named` 执行（上传媒体 → 注入标准参数 → `POST /prompt` → 轮询 → 归档产物）。
//!
//! 运行（需本机 ComfyUI，默认 http://127.0.0.1:8188，`AVA_COMFY_BASE` 可覆盖）：
//!
//! ```text
//! # 多图（4 张参考图，H3 多帧参考图生视频，真实生成约数分钟）
//! cargo run -p ava-comfy --example media_inputs -- multi-image <图片路径> [图片路径...]
//!
//! # 双图编辑（qwen_image_edit_2511，较快）
//! cargo run -p ava-comfy --example media_inputs -- qwen-edit <原图> <参考图>
//!
//! # 视频输入（H3 ControlNet 视频重绘）
//! cargo run -p ava-comfy --example media_inputs -- video <源视频.mp4>
//!
//! # 音频 + 图片输入（WAN 2.2 s2v）
//! cargo run -p ava-comfy --example media_inputs -- audio <图片> <音频.wav>
//! ```

use std::path::{Path, PathBuf};

use ava_comfy::{
    detect_format, import_workflow, run_named, scan_workflows_dir, ui_to_api, ComfyClient,
    ComfyConfig, MediaInput, NamedMedia, RunRequest, WorkflowFormat,
};

fn base_url() -> String {
    std::env::var("AVA_COMFY_BASE").unwrap_or_else(|_| "http://127.0.0.1:8188".into())
}

fn temp_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_comfy_example_{tag}"))
}

/// 把实例上的指定工作流转换并导入本地目录，返回可执行的模型名。
async fn import_from_instance(
    client: &ComfyClient,
    workflows_dir: &Path,
    stem: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let object_info = client.object_info().await?;
    let path = format!("workflows/{stem}.json");
    let ui = client.read_instance_workflow(&path).await?;
    assert_eq!(
        detect_format(&ui),
        WorkflowFormat::Ui,
        "{stem} 应为 UI 格式"
    );
    let api = ui_to_api(&ui, &object_info)?;
    let report = import_workflow(workflows_dir, stem, &api)?;
    println!("已导入: {} → {}", stem, report.path.display());
    Ok(())
}

/// 执行并打印归档产物。
async fn run_and_report(
    client: &ComfyClient,
    workflows_dir: &Path,
    name: &str,
    request: RunRequest,
) -> Result<(), Box<dyn std::error::Error>> {
    let artifacts = temp_root("out");
    let result = run_named(client, workflows_dir, name, request, &artifacts, None).await?;
    println!("prompt_id = {}", result.prompt_id);
    for out in &result.outputs {
        println!("产物 [{:?}] {}", out.kind, out.path.display());
    }
    Ok(())
}

/// 多图输入：`video_minimax_h3_multiframe_reference` 有 4 个 LoadImage，
/// `images` 按节点 id 数值序对齐注入；提供少于 4 个时其余保持文件原值。
async fn demo_multi_image(image_paths: &[PathBuf]) -> Result<(), Box<dyn std::error::Error>> {
    let client = ComfyClient::new(ComfyConfig::new(base_url()))?;
    let dir = temp_root("wf");
    import_from_instance(&client, &dir, "video_minimax_h3_multiframe_reference").await?;

    let models = scan_workflows_dir(&dir)?;
    let model = models
        .iter()
        .find(|m| m.name == "video_minimax_h3_multiframe_reference");
    println!(
        "能力: image_input_count={:?} has_prompt={:?} has_seed={:?}",
        model.map(|m| m.image_input_count),
        model.map(|m| m.has_prompt),
        model.map(|m| m.has_seed),
    );

    let request = RunRequest {
        // 4 张参考图按序注入全部 LoadImage 节点。
        images: image_paths
            .iter()
            .map(|p| NamedMedia::unnamed(MediaInput::Path(p.clone())))
            .collect(),
        prompt: Some("a woman smiling and waving at the camera".into()),
        seed: Some(42),
        ..Default::default()
    };
    run_and_report(
        &client,
        &dir,
        "video_minimax_h3_multiframe_reference",
        request,
    )
    .await
}

/// 双图输入：`image_qwen_image_edit_2511`（原图 + 参考图），较快的多图演示。
async fn demo_qwen_edit(
    original: PathBuf,
    reference: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let client = ComfyClient::new(ComfyConfig::new(base_url()))?;
    let dir = temp_root("wf");
    import_from_instance(&client, &dir, "image_qwen_image_edit_2511").await?;

    // 该工作流的文本编码用领域节点 TextEncodeQwenImageEditPlus（68=正/69=负），
    // 不在标准 prompt 识别范围——用 overrides 显式寻址（v2 的设计边界）。
    let mut overrides = serde_json::Map::new();
    overrides.insert("68.text".into(), serde_json::json!("把背景换成黄昏的海边"));

    let request = RunRequest {
        images: vec![
            NamedMedia::unnamed(MediaInput::Path(original)),
            NamedMedia::unnamed(MediaInput::Path(reference)),
        ],
        overrides,
        seed: Some(42),
        ..Default::default()
    };
    run_and_report(&client, &dir, "image_qwen_image_edit_2511", request).await
}

/// 视频输入：`video_minimax_h3_fun_controlnet_union` 的 `LoadVideo.file`
/// 注入上传后的服务端文件名（`/upload/image` 对 mp4 同样生效）。
async fn demo_video(source_video: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let client = ComfyClient::new(ComfyConfig::new(base_url()))?;
    let dir = temp_root("wf");
    import_from_instance(&client, &dir, "video_minimax_h3_fun_controlnet_union").await?;

    let request = RunRequest {
        video: Some(MediaInput::Path(source_video)),
        prompt: Some("a woman dancing, cinematic lighting".into()),
        seed: Some(42),
        ..Default::default()
    };
    run_and_report(
        &client,
        &dir,
        "video_minimax_h3_fun_controlnet_union",
        request,
    )
    .await
}

/// 音频 + 图片输入：`video_wan2_2_14B_s2v` 同时识别 `LoadImage.image` 与
/// `LoadAudio.audio`，一次请求同时注入两种媒体。
async fn demo_audio(image: PathBuf, audio: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let client = ComfyClient::new(ComfyConfig::new(base_url()))?;
    let dir = temp_root("wf");
    import_from_instance(&client, &dir, "video_wan2_2_14B_s2v").await?;

    let request = RunRequest {
        images: vec![NamedMedia::unnamed(MediaInput::Path(image))],
        audio: Some(MediaInput::Path(audio)),
        prompt: Some("singing performance, vivid expression".into()),
        seed: Some(42),
        ..Default::default()
    };
    run_and_report(&client, &dir, "video_wan2_2_14B_s2v", request).await
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("multi-image") => {
            demo_multi_image(&args[1..].iter().map(PathBuf::from).collect::<Vec<_>>()).await
        }
        Some("qwen-edit") if args.len() >= 3 => {
            demo_qwen_edit(PathBuf::from(&args[1]), PathBuf::from(&args[2])).await
        }
        Some("video") if args.len() >= 2 => demo_video(PathBuf::from(&args[1])).await,
        Some("audio") if args.len() >= 3 => {
            demo_audio(PathBuf::from(&args[1]), PathBuf::from(&args[2])).await
        }
        _ => {
            eprintln!("用法: media_inputs <multi-image|qwen-edit|video|audio> [参数...]");
            eprintln!("详见本文件头部文档注释。");
            Ok(())
        }
    }
}
