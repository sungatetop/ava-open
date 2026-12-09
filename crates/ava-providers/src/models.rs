//! 共享层（models.rs）：纯数据模型 + 跨供应商复用的纯函数，**不含任何 `/models` 请求**。
//!
//! - 统一数据模型：`ModelEntry` / `ModelPrice`。
//! - 共享纯函数：`derive_kind` / `derive_task_abilities` / `extract_tokens` /
//!   `extract_prices` / `build_entry` / `is_creative_kind`。
//!
//! 各供应商模块文件（`dashscope.rs` / `openai_compat.rs` / `minimax.rs` / `kimi.rs` /
//! `deepseek.rs` / `zhipu.rs`）各自实现**针对自己的模型请求接口**
//! （`GET /models` / 原生分页），并复用本模块的纯函数把响应归一化为
//! 统一 `ModelEntry`。模型源构造与供应商分发见 [`model_sources`](crate::model_sources)。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capabilities::{infer_family, parse_remote_model_entry, ModelCapabilities};

// 统一重新导出：外部（ava-creative / ava-server / 前端）使用 ModelEntry.kind 时，
// 类型可从同一入口 `ava_providers::models::ModelKind` 获取。
pub use crate::capabilities::ModelKind;

// -----------------------------------------------------------------------------
// ModelEntry / ModelPrice
// -----------------------------------------------------------------------------

/// 统一模型信息对象（**不含 task_types**）。
///
/// 作为全链路唯一的模型信息数据结构（ava-providers → ava-creative → ava-server →
/// 前端），直接落盘于 `providers.models`（`ProviderConfig.models: Vec<ModelEntry>`）：
/// - `kind`：主分类（Chat / ImageGeneration / VideoGeneration / Tts / Asr …），
///   由 `derive_kind` 推导。
/// - `capabilities`：模型能力（tools/vision/pdf/parallel/streaming/窗口/reasoning/
///   sampling/family/kind）。供应商 `/models` 显式报告或用户编辑时 `Some`，未知为
///   `None`，读取侧经 [`ModelEntry::to_capabilities`] 回退静态启发式。
/// - `input_modalities` / `output_modalities`：输入/输出模态（text/image/video/audio），
///   供创作域 `task_abilities` 派生细粒度任务能力。
/// - `raw`：保留供应商原始 /models 条目（inference_metadata / 计费字段等）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    /// 唯一 id：{provider_id}:{model_id}（一行一模型）。
    pub id: String,
    /// 所属供应商 id（aliyun / openai / minimax …）。
    pub provider_id: String,
    /// 模型的原始 id（`qwen-image-3.0` / `gpt-image-1` …），亦为路由键 / 请求 model 字段。
    pub model_id: String,
    /// 展示名称（`Qwen-Image-3.0` …）。
    pub name: String,
    /// 输出品类（Chat / ImageGeneration / VideoGeneration / Tts / Asr …）。
    pub kind: ModelKind,
    /// 状态（active / deprecated / 供应商原样）。
    #[serde(default = "default_status")]
    pub status: String,
    /// 描述（允许为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 上下文窗口（文本模型常见，图像/视频多为 null；允许为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// 最大输入 token（允许为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u32>,
    /// 最大输出 token（允许为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u32>,
    /// 供应商价格条目（供应商原样，不聚合；允许为空数组 = 无价格信息）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prices: Vec<ModelPrice>,
    /// 供应商原始字段（未分类的额外元数据，透传给前端/计费；允许为空）。
    /// 例如阿里云的 published_time / inference_provider / capabilities / inference_metadata。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
    /// 模型能力（供应商显式报告 / 用户编辑；`None`=未知，读取侧回退静态启发式）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapabilities>,
    /// 支持的输入模态（text/image/video/audio；允许为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modalities: Vec<String>,
    /// 支持的输出模态（text/image/video/audio；允许为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modalities: Vec<String>,
    /// DashScope 原生 `features[]`：cache / function-calling / structured-outputs / web-search …
    /// 其它供应商归一化后对齐此口径。允许为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// DashScope 原生 `capabilities[]` 标签（TG / VU / Reasoning / IG / VG / TTS / ASR …）。
    /// 作为 `kind` 与创作 `task_abilities` 派生的**唯一信源**（不做名称推断兜底）。
    /// 其它供应商归一化后对齐此口径。允许为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// 任务处理能力集合（非互斥，模型可具多种能力）。
    /// 由 `capabilities`（tags）+ 模态在 `build_entry` 中**一次性解析并存储**，
    /// 供创作域直接消费，**不再由前端 / ava-creative 二次派生**。
    /// 例：`wan-image-3.0-plus` → [text_to_image, text_image_to_image]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_abilities: Vec<String>,
    /// DashScope 原生 `provider` 值（qwen / kling / vidu / mini-max … 共 16 种），
    /// 与 `provider_id`（dashscope / openai …）区分，便于 UI 按真实厂商过滤。允许为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_tag: Option<String>,
    /// 实际推理方（aliyun-bailian / vidu / kling …）。允许为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_provider: Option<String>,
    /// 发布时间（DashScope 格式 "YYYY-MM-DD HH:mm:ss"），用于排序。允许为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

/// 单条价格（计费信息）。按供应商原样保留，全部允许为空。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelPrice {
    /// 原始计费 type（如 `qima_input_1k`、`input_tokens_1k`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 原始单价（字符串形式保留精度，如 `"0.02"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_text: Option<String>,
    /// 单价（浮点解析值，解析失败则为 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    /// 计价单位（每千Token / 每张 / 每秒 / 每分 …）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 展示名称（如「1K图片生成」）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 时段价格标签（阿里云 time_band）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_band: Option<String>,
    /// 价格档位名称（阿里云 range_name：Default / …）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
}

fn default_status() -> String { "active".to_string() }

// -----------------------------------------------------------------------------
// 共享纯函数
// -----------------------------------------------------------------------------

/// 推导出模型的 `ModelKind`。
///
/// 封装现有的 `parse_remote_model_entry`，同时兼容阿里云 `capabilities[]` 字段。
pub fn derive_kind(model_id: &str, entry: &Value) -> ModelKind {
    // 1) 阿里云：capabilities 数组优先，kind 按「互斥优先级」判定：
    //    RealtimeChat > RealtimeAsr > RealtimeTts > RealtimeAudioTranslate >
    //    ASR > TTS > 3D > IG > VG > Chat（与前端 mapCapsKindToEntryKind 对齐）。
    if let Some(caps) = entry["capabilities"].as_array() {
        let tags: Vec<&str> = caps.iter().filter_map(|c| c.as_str()).collect();
        if tags.contains(&"Realtime-Chatting") || tags.contains(&"Realtime-Omni") {
            return ModelKind::RealtimeChat;
        }
        if tags.contains(&"Realtime-ASR") {
            return ModelKind::RealtimeAsr;
        }
        if tags.contains(&"Realtime-Text-to-Speech") {
            return ModelKind::RealtimeTts;
        }
        if tags.contains(&"Realtime-Audio-Translate") {
            return ModelKind::RealtimeAudioTranslate;
        }
        if tags.contains(&"ASR") {
            return ModelKind::Asr;
        }
        if tags.contains(&"TTS") {
            return ModelKind::Tts;
        }
        if tags.contains(&"3D-generation") {
            return ModelKind::ThreeDGeneration;
        }
        if tags.contains(&"IG") {
            return ModelKind::ImageGeneration;
        }
        if tags.contains(&"VG") {
            return ModelKind::VideoGeneration;
        }
        // TG / Reasoning / VU / Realtime-* → Chat（不影响创作分类）。
    }
    // 2) OpenAI 标准 / 其他：回退到静态 parse_remote_model_entry。
    parse_remote_model_entry(model_id, entry).0
}

/// 推导模型的任务处理能力集合（非互斥，可多个）。
///
/// 由 `capabilities[]`（tags）+ 输入/输出模态联合派生，作为 `task_abilities` 的唯一信源。
/// 不做模型名关键词推断（无兜底）：无 tags 或无法判定时返回空数组。
pub fn derive_task_abilities(entry: &Value) -> Vec<String> {
    let tags: Vec<&str> = entry["capabilities"]
        .as_array()
        .map(|caps| caps.iter().filter_map(|c| c.as_str()).collect())
        .unwrap_or_default();
    let has = |t: &str| tags.contains(&t);
    let in_mod = |m: &str| {
        entry["inference_metadata"]["request_modality"]
            .as_array()
            .map(|a| a.iter().any(|x| x.as_str() == Some(m)))
            .unwrap_or(false)
    };
    let out_mod = |m: &str| {
        entry["inference_metadata"]["response_modality"]
            .as_array()
            .map(|a| a.iter().any(|x| x.as_str() == Some(m)))
            .unwrap_or(false)
    };
    let has_text_in = in_mod("Text");
    let has_text_out = out_mod("Text");
    let has_image_in = in_mod("Image");
    let has_image_out = out_mod("Image");
    let has_video_in = in_mod("Video");
    let has_video_out = out_mod("Video");
    let has_audio_in = in_mod("Audio");
    let has_audio_out = out_mod("Audio");

    let mut out = Vec::new();
    if has("IG") {
        if has_image_in && has_image_out {
            if has_text_in {
                out.push("text_image_to_image".to_string());
            } else {
                out.push("image_edit".to_string());
            }
        } else if has_text_in && has_image_out {
            out.push("text_to_image".to_string());
        }
    }
    if has("VG") {
        if has_video_in && has_video_out {
            out.push("video_edit".to_string());
        }
        if has_image_in {
            if has_text_in {
                out.push("text_image_to_video".to_string());
            } else {
                out.push("reference_to_video".to_string());
            }
        }
        if has_text_in && !has_image_in {
            out.push("text_to_video".to_string());
        }
    }
    if has("TTS") {
        if has_audio_out && has_audio_in {
            out.push("voice_clone".to_string());
        }
        if has_text_in && has_audio_out {
            out.push("text_to_speech".to_string());
        }
    }
    if has("3D-generation") {
        if has_text_in {
            out.push("text_to_3d".to_string());
        }
        if has_image_in {
            out.push("image_to_3d".to_string());
        }
    }
    if has("ASR") && has_audio_in && has_text_out {
        out.push("speech_to_text".to_string());
    }
    if has("Realtime-Chatting") || has("Realtime-Omni") {
        out.push("realtime_chat".to_string());
    }
    if has("Realtime-ASR") {
        out.push("realtime_asr".to_string());
    }
    if has("Realtime-Text-to-Speech") {
        out.push("realtime_tts".to_string());
    }
    if has("Realtime-Audio-Translate") {
        out.push("realtime_audio_translate".to_string());
    }
    // 音乐生成：无 TTS/ASR 标签，但输出 Audio 且输入 Text（如 musicgen/suno）。
    if !has("TTS")
        && !has("ASR")
        && has_audio_out
        && has_text_in
        && (tags.iter().any(|t| t.contains("music")) || out.is_empty())
    {
        out.push("music_generation".to_string());
    }
    // Chat（text_process 对应 Chat）：纯文本对话模型。
    if out.is_empty() && has_text_in && has_text_out {
        out.push("text_process".to_string());
    }
    out
}

/// 从模型条目 JSON 提取 token 元数据：(context_window, max_input_tokens, max_output_tokens)。
///
/// 全部允许为空。兼容字段：
/// - DashScope：`model_info.context_window`
/// - vLLM / OpenAI 兼容引擎：顶层 `max_model_len`（引擎启动真值，总窗口）
/// - OpenAI 标准：顶层 `context_window` / `max_tokens` / `max_output_tokens`
pub fn extract_tokens(entry: &Value) -> (Option<u32>, Option<u32>, Option<u32>) {
    let cw = entry
        .pointer("/model_info/context_window")
        .and_then(as_u32_flex)
        .or_else(|| entry.get("context_window").and_then(as_u32_flex))
        .or_else(|| entry.get("max_model_len").and_then(as_u32_flex));
    let it = entry
        .pointer("/model_info/max_input_tokens")
        .and_then(as_u32_flex)
        .or_else(|| entry.get("max_tokens").and_then(as_u32_flex));
    let ot = entry
        .pointer("/model_info/max_output_tokens")
        .and_then(as_u32_flex)
        .or_else(|| entry.get("max_output_tokens").and_then(as_u32_flex));
    (cw, it, ot)
}

fn as_u32_flex(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_i64().and_then(|n| u32::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
}

/// 从模型条目 JSON 提取价格条目，**按供应商原样保留**。
///
/// 兼容阿里云 `prices[].prices[{type, price, price_unit, price_name, time_band}]` +
/// `range_name`。
pub fn extract_prices(entry: &Value) -> Vec<ModelPrice> {
    let mut out = Vec::new();
    if let Some(bands) = entry["prices"].as_array() {
        for band in bands {
            let range = band.get("range_name").and_then(|v| v.as_str().map(String::from));
            if let Some(items) = band["prices"].as_array() {
                for item in items {
                    let kind = item.get("type").and_then(|v| v.as_str().map(String::from));
                    let price_text = item.get("price").and_then(|v| v.as_str().map(String::from));
                    let price = price_text.as_deref().and_then(|s| s.parse::<f64>().ok());
                    let unit = item.get("price_unit").and_then(|v| v.as_str().map(String::from));
                    let name = item.get("price_name").and_then(|v| v.as_str().map(String::from));
                    let time_band = item.get("time_band").and_then(|v| v.as_str().map(String::from));
                    out.push(ModelPrice {
                        kind,
                        price_text,
                        price,
                        unit,
                        name,
                        time_band,
                        range: range.clone(),
                    });
                }
            }
        }
    }
    out
}

/// 判定价格条目是否为「每千 Token」计价。
///
/// 供应商数据异构：kind 形如 `input_tokens_1k` / `qima_input_1k`（自带 1k 语义），
/// 或 unit 显式标注「每千Token」。二者任一命中即视为按千 Token 计价。
fn is_per_1k_tokens(kind: &str, unit: Option<&str>) -> bool {
    if kind.to_ascii_lowercase().contains("1k") {
        return true;
    }
    match unit {
        Some(u) => {
            let u = u.to_ascii_lowercase();
            u.contains("token") && (u.contains("1k") || u.contains('千'))
        }
        None => false,
    }
}

/// 从供应商价格条目提取「每千 Token」的输入/输出单价（美元）。
///
/// 解释规则保守（确定性的最小交集）：`kind` 含 input/output 且条目可判定为
/// 按千 Token 计价（见 [`is_per_1k_tokens`]）；任一侧缺失或无法解释（如按张/
/// 按秒计价的创作模型）返回 `None`，调用方成本保持 0.0。
pub fn per_1k_token_prices(prices: &[ModelPrice]) -> Option<(f64, f64)> {
    let mut input = None;
    let mut output = None;
    for p in prices {
        let (Some(price), Some(kind)) = (p.price, p.kind.as_deref()) else { continue };
        if !is_per_1k_tokens(kind, p.unit.as_deref()) {
            continue;
        }
        let k = kind.to_ascii_lowercase();
        if k.contains("input") && input.is_none() {
            input = Some(price);
        } else if k.contains("output") && output.is_none() {
            output = Some(price);
        }
    }
    match (input, output) {
        (Some(i), Some(o)) => Some((i, o)),
        _ => None,
    }
}

/// 一行一模型：从供应商单条 `/models` JSON 构建统一 `ModelEntry`（id=`{provider_id}:{model_id}`）。
///
/// 差异化模块解析出 `(model_id, name, kind, entry, description)` 后统一调用；
/// `raw` 保留原始条目供创作域在 kind 不够细分时**补充**派生细粒度任务类型。
pub fn build_entry(
    provider_id: &str,
    model_id: &str,
    name: &str,
    kind: ModelKind,
    entry: &Value,
    description: Option<String>,
) -> ModelEntry {
    let (context_window, input_tokens, output_tokens) = extract_tokens(entry);
    let prices = extract_prices(entry);
    // 能力：网关字段解析（vision/tools/parallel…）→ kind 对齐条目主分类。
    // 非 Chat 品类直接走专用壳（不参与对话能力），Chat 保留网关解析的视觉/工具事实。
    let (_, mut parsed) = parse_remote_model_entry(model_id, entry);
    // DashScope 原生：features / capabilities / inference_metadata → parsed caps
    // （parse_remote_model_entry 按 OpenAI 字段，不认识 DashScope 的 features 数组，
    //  所以这里补一轮显式映射，保证 vision/pdf/parallel/streaming 被正确置位）。
    augment_dashscope_caps(entry, &mut parsed);
    let mut caps = caps_for_kind(kind, parsed);
    if caps.context_window_input.is_none() {
        caps.context_window_input = context_window;
    }
    if caps.context_window_output.is_none() {
        caps.context_window_output = output_tokens;
    }
    if caps.family.is_none() {
        caps.family = infer_family(model_id);
    }
    // 推理 token 档位：仅当 model_info 显式提供时填充（生图/视频/ASR/TTS 为 None，不推断）。
    if caps.reasoning.is_none() {
        caps.reasoning = extract_reasoning_caps(entry);
    }
    ModelEntry {
        id: format!("{provider_id}:{model_id}"),
        provider_id: provider_id.to_string(),
        model_id: model_id.to_string(),
        name: name.to_string(),
        kind,
        status: default_status(),
        description,
        context_window,
        input_tokens,
        output_tokens,
        prices,
        raw: Some(entry.clone()),
        capabilities: Some(caps),
        input_modalities: extract_modalities(entry, INPUT_MODALITY_KEYS),
        output_modalities: extract_modalities(entry, OUTPUT_MODALITY_KEYS),
        features: extract_string_array(entry, "features"),
        tags: extract_string_array(entry, "capabilities"),
        task_abilities: derive_task_abilities(entry),
        vendor_tag: entry.get("provider").and_then(Value::as_str).map(String::from),
        inference_provider: entry
            .get("inference_provider")
            .and_then(Value::as_str)
            .map(String::from),
        published_at: entry
            .get("published_time")
            .and_then(Value::as_str)
            .map(String::from),
    }
}

/// 提取 DashScope `model_info` 的推理 token 档位；无则 `None`（不推断）。
fn extract_reasoning_caps(entry: &Value) -> Option<crate::capabilities::ReasoningCaps> {
    let info = entry.get("model_info")?;
    let max_tokens = info
        .get("max_reasoning_tokens")
        .and_then(as_u32_flex);
    let input_tokens = info
        .get("reasoning_max_input_tokens")
        .and_then(as_u32_flex);
    let output_tokens = info
        .get("reasoning_max_output_tokens")
        .and_then(as_u32_flex);
    if max_tokens.is_none() && input_tokens.is_none() && output_tokens.is_none() {
        return None;
    }
    Some(crate::capabilities::ReasoningCaps {
        max_tokens,
        input_tokens,
        output_tokens,
    })
}

/// 提取顶层字符串数组字段（DashScope `features` / `capabilities`），缺失返回空。
fn extract_string_array(entry: &Value, key: &str) -> Vec<String> {
    entry
        .get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default()
}

impl ModelEntry {
    /// 生效能力：单源委托 [`crate::capabilities::effective_for`]（P2-c-1）。
    ///
    /// 显式条目能力 > kind 派生 > 静态启发式兜底；作为 `ProviderModel::
    /// effective_capabilities` 的替代（`ProviderModel` 已移除，能力统一由
    /// `ModelEntry.capabilities` 承载）。
    pub fn to_capabilities(&self) -> ModelCapabilities {
        crate::capabilities::effective_for(self)
    }
}

/// 输入模态提取候选路径（openrouter 架构字段 + DashScope inference_metadata + 通用顶层）。
const INPUT_MODALITY_KEYS: &[&str] = &[
    "architecture/input_modalities",
    "inference_metadata/request_modality",
    "input_modalities",
];

/// 输出模态提取候选路径。
const OUTPUT_MODALITY_KEYS: &[&str] = &[
    "architecture/output_modalities",
    "inference_metadata/response_modality",
    "output_modalities",
];

/// 从模型条目 JSON 提取模态数组（text/image/video/audio）。按候选路径依次尝试，
/// 命中非空数组即返回；全部缺失返回空（由 `derive_task_abilities` 回退启发式）。
fn extract_modalities(entry: &Value, keys: &[&str]) -> Vec<String> {
    for key in keys {
        let found: Vec<String> = entry
            .pointer(&format!("/{key}"))
            .or_else(|| entry.get(*key))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// 按主分类取能力壳：Chat 用网关解析结果（保留视觉/工具事实），其余品类用专用壳。
fn caps_for_kind(kind: ModelKind, parsed: ModelCapabilities) -> ModelCapabilities {
    let mut caps = match kind {
        ModelKind::Chat => parsed,
        ModelKind::Embedding => ModelCapabilities::embedding(),
        ModelKind::Reranker => ModelCapabilities::reranker(),
        ModelKind::ImageGeneration => ModelCapabilities::image_generation(),
        ModelKind::VideoGeneration => ModelCapabilities::video_generation(),
        ModelKind::MusicGeneration => ModelCapabilities::music_generation(),
        ModelKind::ThreeDGeneration => ModelCapabilities::three_d_generation(),
        ModelKind::RealtimeChat => ModelCapabilities::realtime_chat(),
        ModelKind::RealtimeAsr => ModelCapabilities::realtime_asr(),
        ModelKind::RealtimeTts => ModelCapabilities::realtime_tts(),
        ModelKind::RealtimeAudioTranslate => ModelCapabilities::realtime_audio_translate(),
        ModelKind::Asr => ModelCapabilities::asr(),
        ModelKind::Tts => ModelCapabilities::tts(),
    };
    caps.kind = Some(kind);
    caps
}

/// 把 DashScope 原生返回的 `features`/`capabilities`/`inference_metadata` 字段映射到
/// 通用 `ModelCapabilities` 壳。`parse_remote_model_entry` 只认识 OpenAI 兼容字段，
/// 所以 DashScope 原生格式必须在这里再覆盖一轮。映射规则与真机响应逐条对齐：
///
/// - `features[] contains "function-calling"` → tools = true
/// - `features[] contains "structured-outputs"` → parallel_tool_calls = true
/// - `features[] contains "batch"` → streaming 不变（默认 true，DashScope 全部聊天支持 stream）
/// - `capabilities[] contains "VU"` / `inference_metadata.request_modality` 含 Image → vision = true
/// - `inference_metadata.request_modality` 含 PDF / File（目前 DashScope 不暴露，保持）
/// - 其余字段（family/kind/context_window_input）不在此处改写，由外层统一处理。
fn augment_dashscope_caps(entry: &Value, caps: &mut ModelCapabilities) {
    let features: Vec<&str> = entry
        .get("features")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let caps_tags: Vec<&str> = entry
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let req_mod: Vec<&str> = entry
        .pointer("/inference_metadata/request_modality")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    if features.contains(&"function-calling") {
        caps.tools = true;
    }
    // DashScope：structured-outputs 出现通常意味着支持并行工具（与 function-calling 搭配）。
    // 我们也把 function-calling alone 的 parallel 置 true（DashScope 原生实现总是按
    // 单并行发送 tools）。
    if features.iter().any(|f| *f == "function-calling" || *f == "structured-outputs") {
        caps.parallel_tool_calls = true;
    }
    // VU (视觉理解) 标签或 request_modality 里含 Image/Video → vision = true。
    if caps_tags.contains(&"VU")
        || req_mod.iter().any(|m| *m == "Image" || *m == "Video")
    {
        caps.vision = true;
    }
    // DashScope 目前原生模型列表不暴露 PDF 能力；PDF 输入实际上是 Omni 系列支持。
    // 我们按 request_modality 含 File / "Multimodal" 宽松推测为 PDF 支持。
    if req_mod.iter().any(|m| *m == "File" || *m == "Multimodal") {
        caps.pdf = true;
    }
    // DashScope 所有聊天模型原生支持流式。
    if matches!(caps.kind, None | Some(ModelKind::Chat)) {
        caps.streaming = true;
    }
}

/// 是否为创作类模型（非纯 Chat / Embedding / Reranker）。
///
/// 各「标准 /models」供应商（openai_compat / kimi / deepseek / zhipu）用它判断
/// 接口产物是否含创作类模型——**不再触发任何兜底**（见 `list_standard_models`）。
pub fn is_creative_kind(kind: ModelKind) -> bool {
    matches!(
        kind,
        ModelKind::ImageGeneration
            | ModelKind::VideoGeneration
            | ModelKind::MusicGeneration
            | ModelKind::ThreeDGeneration
            | ModelKind::Tts
            | ModelKind::Asr
            | ModelKind::RealtimeChat
            | ModelKind::RealtimeAsr
            | ModelKind::RealtimeTts
            | ModelKind::RealtimeAudioTranslate
    )
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;