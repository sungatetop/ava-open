//! 本地工作流目录 → 创作模型清单（扫描 + 模态推断 + 参数能力识别）。

use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::catalog;
use crate::error::ComfyError;
use crate::graph;

/// 模型模态（按输出节点 class_type 推断）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelModality {
    /// 图片输出（SaveImage）。
    Image,
    /// 视频输出（VHS_VideoCombine / SaveVideo / SaveWEBM）。
    Video,
    /// 音频输出（SaveAudio）。
    Audio,
    /// 未识别到输出节点。
    Unknown,
}

impl std::fmt::Display for ModelModality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Unknown => "unknown",
        };
        f.write_str(text)
    }
}

/// 本地工作流模型条目（`ModelEntry` 语义下的 model id = [`Self::name`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComfyWorkflowModel {
    /// 模型名 = 工作流文件名去 `.json`。
    pub name: String,
    /// 模态。
    pub modality: ModelModality,
    /// 识别到 prompt 注入能力（有标准 prompt 节点，或参数目录含任一文本参数
    /// ——顶层 prompt 可回退注入首个 Text 参数，阶段 3a 语义）。
    pub has_prompt: bool,
    /// 识别到的图片输入点数量（`LoadImage` 节点数，0 = 无图生图能力）。
    pub image_input_count: usize,
    /// 识别到视频输入（`LoadVideo.file`）。
    pub has_video_input: bool,
    /// 识别到音频输入（`LoadAudio.audio`）。
    pub has_audio_input: bool,
    /// 识别到标准 latent 尺寸节点（width/height 可注入）。
    pub has_size: bool,
    /// 识别到采样器 seed。
    pub has_seed: bool,
}

/// 扫描工作流目录：每个 `*.json` 视为一个 API 格式工作流模型。
///
/// 目录不存在返回空列表；单个文件解析失败跳过（不阻断整体枚举）。
pub fn scan_workflows_dir(dir: &Path) -> Result<Vec<ComfyWorkflowModel>, ComfyError> {
    let mut models = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(models),
        Err(source) => return Err(ComfyError::Io(source)),
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&content) else {
            continue;
        };
        let params = graph::standard_params(&value);
        // has_prompt 语义（阶段 3a）：标准 prompt 节点，或目录含任一 Text 参数
        //（目录解析失败按无文本参数降级，与单文件跳过策略一致）。
        let has_text_param = catalog::local_catalog(&value)
            .map(|c| c.iter().any(|p| matches!(p.kind, catalog::ParamKind::Text)))
            .unwrap_or(false);
        models.push(ComfyWorkflowModel {
            name: name.to_string(),
            modality: infer_modality(&value),
            has_prompt: params.prompt.is_some() || has_text_param,
            image_input_count: params.images.len(),
            has_video_input: params.video.is_some(),
            has_audio_input: params.audio.is_some(),
            has_size: params.size_node.is_some(),
            has_seed: !params.seeds.is_empty(),
        });
    }
    Ok(models)
}

/// 模态推断：视频 > 音频 > 图片 > 未知（按图中输出节点 class_type）。
fn infer_modality(graph_value: &Value) -> ModelModality {
    let mut has_video = false;
    let mut has_audio = false;
    let mut has_image = false;
    if let Some(nodes) = graph_value.as_object() {
        for node in nodes.values() {
            let Some(class_type) = node.get("class_type").and_then(Value::as_str) else {
                continue;
            };
            if class_type.contains("VideoCombine")
                || class_type.contains("SaveVideo")
                || class_type.contains("SaveWEBM")
            {
                has_video = true;
            } else if class_type.starts_with("SaveAudio") {
                has_audio = true;
            } else if class_type == "SaveImage" {
                has_image = true;
            }
        }
    }
    if has_video {
        ModelModality::Video
    } else if has_audio {
        ModelModality::Audio
    } else if has_image {
        ModelModality::Image
    } else {
        ModelModality::Unknown
    }
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
