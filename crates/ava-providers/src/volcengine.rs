//! 火山引擎（Volcano Engine Ark 方舟）供应商模块。
//!
//! - 聊天：由统一 `providers` 表 `protocol=openai` 走 openai 兼容内核（Ark
//!   `/chat/completions` 与 OpenAI 协议兼容），本模块不重复实现。
//! - 模型：`list_models` 走 Ark 原生 `GET {base}/models`，按 `domain` 映射主分类
//!   （kind）、按原生 `task_type` 映射创作任务能力（task_abilities 唯一信源，
//!   覆盖共享派生）；条目归一化为 DashScope 风格后复用 [`build_entry`]。

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::models::{build_entry, ModelEntry, ModelKind};
use crate::provider::ModelListProvider;

/// 火山方舟（Ark）官方端点（OpenAI 兼容聊天 + 原生 `/models` / 创作接口）。
pub const VOLCENGINE_BASE_URL: &str = "https://ark.cn-beijing.volces.com/api/v3";

/// 火山引擎供应商模型源（Ark 原生 `/models` 同步）。
pub struct VolcEngineModelSource {
    id: String,
    base_url: String,
    api_key: Option<String>,
}

impl VolcEngineModelSource {
    pub fn new(id: String, base_url: String, api_key: Option<String>) -> Self {
        Self { id, base_url, api_key }
    }

    /// 从模型同步配置构造（端点固定为官方 Ark，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(
            source.id.clone(),
            VOLCENGINE_BASE_URL.to_string(),
            Some(source.api_key.clone()),
        )
    }
}

#[async_trait]
impl ModelListProvider for VolcEngineModelSource {
    async fn list_models(&self) -> Vec<ModelEntry> {
        let url = format!("{}/models", self.base_url.trim_end_matches('/'));
        let mut req = reqwest::Client::new().get(&url);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let Ok(resp) = req.send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            tracing::warn!(status = %resp.status(), "Ark /models 请求失败");
            return Vec::new();
        }
        let Ok(json) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let arr = json["data"].as_array().cloned().unwrap_or_default();
        arr.iter()
            .filter_map(|entry| parse_ark_model(&self.id, entry))
            .collect()
    }
}

/// Ark 旧条目无 `domain` 字段（2025 中期以前的 embedding / rerank 系列等）时，
/// 按模型名关键词派生 kind；无法识别回退 Chat。
fn kind_from_model_id(model_id: &str) -> ModelKind {
    let id = model_id.to_ascii_lowercase();
    if id.contains("embedding") {
        ModelKind::Embedding
    } else if id.contains("rerank") {
        ModelKind::Reranker
    } else {
        ModelKind::Chat
    }
}

/// Ark `domain` → 统一 [`ModelKind`]。
///
/// LLM / VLM / Router 等对话类统一归 Chat（VLM 的视觉事实经 VU 标签落到 capabilities）。
fn kind_for_domain(domain: &str) -> ModelKind {
    match domain {
        "ImageGeneration" => ModelKind::ImageGeneration,
        "VideoGeneration" => ModelKind::VideoGeneration,
        "3DGeneration" => ModelKind::ThreeDGeneration,
        "Embedding" => ModelKind::Embedding,
        "Tts" | "SpeechGeneration" => ModelKind::Tts,
        "Asr" | "SpeechRecognition" => ModelKind::Asr,
        "MusicGeneration" => ModelKind::MusicGeneration,
        _ => ModelKind::Chat,
    }
}

/// Ark `domain`（+ 是否含图像输入）→ DashScope 式能力标签。
///
/// 供共享 `build_entry` / `augment_dashscope_caps` 消费：IG / VG / 3D-generation 驱动
/// kind 对齐与 task 派生兜底；VU 让 VLM 的 vision 事实正确落位。
fn tags_for_domain(domain: &str, has_image_input: bool) -> Vec<&'static str> {
    match domain {
        "ImageGeneration" => vec!["IG"],
        "VideoGeneration" => vec!["VG"],
        "3DGeneration" => vec!["3D-generation"],
        "Tts" | "SpeechGeneration" => vec!["TTS"],
        "Asr" | "SpeechRecognition" => vec!["ASR"],
        _ if has_image_input => vec!["VU"],
        _ => Vec::new(),
    }
}

/// Ark 原生 `task_type[]` → ava 创作任务类型（`CreativeTaskType` 词表）。
///
/// 忽略聊天/嵌入类任务（text_generation / visual_question_answering / *_embedding）；
/// 3D（image_to_3D）暂无对应创作任务类型，同样忽略（模型保留在模型引擎页）。
fn map_task_types(task_types: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for tt in task_types {
        let mapped = match *tt {
            "text_to_image" => "text_to_image",
            // Ark 图生图以文本提示驱动，语义对齐 ava 的 text_image_to_image。
            "image_to_image" => "text_image_to_image",
            "text_to_video" => "text_to_video",
            // Ark 图生视频/多模态生视频均支持文本+图像提示。
            "image_to_video" | "multimodal_to_video" => "text_image_to_video",
            // 视频编辑与视频续写统一归视频编辑类。
            "video_editing" | "video_extension" => "video_edit",
            "speech_to_text" => "speech_to_text",
            "text_to_speech" => "text_to_speech",
            "text_to_music" => "music_generation",
            _ => continue,
        };
        if !out.iter().any(|x| x == mapped) {
            out.push(mapped.to_string());
        }
    }
    out
}

/// 把 Ark 原始条目归一化为共享提取器（`build_entry` / `extract_tokens` /
/// `augment_dashscope_caps`）认识的 DashScope 风格 JSON。
fn normalize_entry(entry: &Value) -> Value {
    let domain = entry["domain"].as_str().unwrap_or("");
    let capitalize = |mods: &Vec<&str>| -> Vec<String> {
        mods.iter()
            .map(|m| {
                let mut c = m.to_string();
                if let Some(first) = c.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                c
            })
            .collect()
    };
    let input_mods: Vec<&str> = entry["modalities"]["input_modalities"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let output_mods: Vec<&str> = entry["modalities"]["output_modalities"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // Ark 嵌套 features 对象 → DashScope 字符串数组（驱动 tools/parallel 置位）。
    let mut features = Vec::new();
    if entry["features"]["tools"]["function_calling"].as_bool() == Some(true) {
        features.push(json!("function-calling"));
    }
    if entry["features"]["structured_outputs"]["json_object"].as_bool() == Some(true)
        || entry["features"]["structured_outputs"]["json_schema"].as_bool() == Some(true)
    {
        features.push(json!("structured-outputs"));
    }
    // token_limits → model_info（对齐 extract_tokens 的读取口径）。
    let model_info = json!({
        "context_window": entry["token_limits"]["context_window"],
        "max_input_tokens": entry["token_limits"]["max_input_token_length"],
        "max_output_tokens": entry["token_limits"]["max_output_token_length"],
    });
    json!({
        "id": entry["id"],
        "name": entry["name"],
        "capabilities": tags_for_domain(domain, input_mods.contains(&"image")),
        "features": features,
        "inference_metadata": {
            "request_modality": capitalize(&input_mods),
            "response_modality": capitalize(&output_mods),
        },
        "model_info": model_info,
    })
}

/// 解析 Ark `/models` 单条目为统一 [`ModelEntry`]。
pub fn parse_ark_model(provider_id: &str, entry: &Value) -> Option<ModelEntry> {
    let model_id = entry["id"].as_str()?;
    let name_raw = entry["name"].as_str().unwrap_or("");
    let name = if name_raw.is_empty() { model_id } else { name_raw };
    let domain = entry["domain"].as_str().unwrap_or("");
    let kind = if domain.is_empty() {
        kind_from_model_id(model_id)
    } else {
        kind_for_domain(domain)
    };
    let normalized = normalize_entry(entry);
    let mut model = build_entry(provider_id, model_id, name, kind, &normalized, None);
    // 创作任务能力：Ark 原生 task_type 是唯一信源，**无条件覆盖**共享派生
    // （粒度更准；3D 等暂无对应创作任务类型的域归空，模型保留在模型引擎页）。
    let task_types: Vec<&str> = entry["task_type"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    model.task_abilities = map_task_types(&task_types);
    Some(model)
}

#[cfg(test)]
#[path = "volcengine_tests.rs"]
mod tests;
