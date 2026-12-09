//! `models` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;
use std::fs;

fn temp_dir(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_comfy_models_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn scan_infers_modality_and_params() {
    let dir = temp_dir("modality");
    fs::write(
        dir.join("image_wf.json"),
        json!({
            "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "p"}},
            "3": {"class_type": "EmptyLatentImage", "inputs": {"width": 512, "height": 512, "batch_size": 1}},
            "6": {"class_type": "SaveImage", "inputs": {}}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("video_wf.json"),
        json!({
            "1": {"class_type": "LoadVideo", "inputs": {"file": "clip.mp4"}},
            "8": {"class_type": "VHS_VideoCombine", "inputs": {}}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("audio_wf.json"),
        json!({
            "1": {"class_type": "LoadAudio", "inputs": {"audio": "song.wav"}},
            "8": {"class_type": "SaveAudio", "inputs": {}}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(dir.join("broken.json"), "not json").unwrap();
    fs::write(dir.join("ignore.txt"), "x").unwrap();

    let models = scan_workflows_dir(&dir).unwrap();
    let by_name = |name: &str| models.iter().find(|m| m.name == name).unwrap().clone();

    let image = by_name("image_wf");
    assert_eq!(image.modality, ModelModality::Image);
    assert!(image.has_prompt);
    assert_eq!(image.image_input_count, 0);
    assert!(image.has_size, "EmptyLatentImage 应识别为尺寸节点");
    assert!(!image.has_seed);

    let video = by_name("video_wf");
    assert_eq!(video.modality, ModelModality::Video);
    assert!(video.has_video_input, "LoadVideo 应识别为视频输入");

    let audio = by_name("audio_wf");
    assert_eq!(audio.modality, ModelModality::Audio);
    assert!(audio.has_audio_input, "LoadAudio 应识别为音频输入");

    assert!(models
        .iter()
        .all(|m| m.name != "broken" && m.name != "ignore"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn scan_reports_seed_and_image_input_capability() {
    let dir = temp_dir("capability");
    fs::write(
        dir.join("img2img.json"),
        json!({
            "9": {"class_type": "LoadImage", "inputs": {"image": "x.png"}},
            "10": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["2", 0]}},
            "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "p"}}
        })
        .to_string(),
    )
    .unwrap();
    let models = scan_workflows_dir(&dir).unwrap();
    let model = models.first().unwrap();
    assert_eq!(model.name, "img2img");
    assert_eq!(model.image_input_count, 1);
    assert!(model.has_seed);
    assert!(model.has_prompt);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn scan_missing_dir_returns_empty() {
    let dir = std::env::temp_dir().join(format!("ava_comfy_missing_{}", std::process::id()));
    let models = scan_workflows_dir(&dir).unwrap();
    assert!(models.is_empty());
}

/// 目录含 Text 参数（无标准 prompt 节点）的工作流应标记 prompt 能力：
/// 顶层 prompt 可回退注入首个 Text 参数（阶段 3a 语义）。
#[test]
fn scan_flags_text_param_workflows_as_prompt_capable() {
    let dir = temp_dir("text_param");
    fs::write(
        dir.join("h3_video.json"),
        json!({
            "11": {"class_type": "CLIPLoader", "inputs": {"clip_name": "clip.safetensors"}},
            "10": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {
                "negative_prompt": "模糊、低质量、畸变等负面提示词的占位长文本",
                "prompt": "一支关于桌面应用演示的科技短片，画面克制而富有电影质感",
                "clip": ["11", 0]}},
            "12": {"class_type": "SaveVideo", "inputs": {"video": ["10", 0]}}
        })
        .to_string(),
    )
    .unwrap();
    let models = scan_workflows_dir(&dir).unwrap();
    let model = models.first().unwrap();
    assert_eq!(model.modality, ModelModality::Video);
    assert!(model.has_prompt, "目录含 Text 参数应标记 prompt 能力");
    assert!(!model.has_seed);
    let _ = fs::remove_dir_all(&dir);
}
