//! 模型能力探测。
//!
//! 通过模型名启发式推断能力，供引擎做优雅降级（如不支持并行工具调用时串行执行）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::models::ModelEntry;
use crate::types::{ReasoningEffort, ThinkingFormat};

/// 模型类型 / 输出品类。
///
/// 设计原则：一个模型有一个主 kind（互斥枚举），生成能力 / 嵌入 / 重排 / 语音识别 /
/// 语音合成各自独立，不再用多个散列 bool 字段组合表达：
/// - Chat + 生图等组合用 `tools=true` + 工具调用实现。
/// - 独立文生图 / 文生视频 / TTS / ASR / 向量 / 重排模型则用对应 kind。
/// - ASR 和 TTS 均与「音频」相关，但方向相反，必须拆分为两个互斥枚举：
///   * ASR：输入音频 → 输出文本（理解类）
///   * TTS：输入文本 → 输出音频（生成类，Text-to-Speech）
///   * AudioGeneration：通用 / 音乐生成（如 Suno / MusicGen），与 TTS 区分开
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    #[default]
    Chat,
    Embedding,
    Reranker,
    /// 原生文生图 / 图生图 / 图编辑模型（Flux / Stable Diffusion / CogView / DALL-E 独立等）。
    ImageGeneration,
    /// 原生文生视频 / 图生视频模型（Sora / Kling / Vidu / Hailuo 等）。
    VideoGeneration,
    /// 音乐生成（Suno / MusicGen 等），与 TTS（文本转语音）区分开。
    MusicGeneration,
    /// 3D 生成（DashScope `3D-generation` 能力）。
    ThreeDGeneration,
    /// 自动语音识别（Audio → Text）。输入音频模态，输出文字；与 Tts 方向相反。
    Asr,
    /// 文本转语音合成（Text → Audio）。典型：CosyVoice / Fish-Speech / Chat-TTS / Qwen3-TTS。
    Tts,
    /// 实时对话 / 实时多模态（Realtime-Chatting / Realtime-Omni）。
    RealtimeChat,
    /// 实时语音识别（Realtime-ASR）。
    RealtimeAsr,
    /// 实时语音合成（Realtime-Text-to-Speech）。
    RealtimeTts,
    /// 实时语音翻译（Realtime-Audio-Translate）。
    RealtimeAudioTranslate,
}

/// 模型系列：用于特定厂商（Qwen / Gemini / GPT 等）的 Prompt / 超参最优预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    #[default]
    Default,
    Gpt5,
    Gemini3,
    Deepseek4,
    Claude,
    Qwen,
    Glm,
    Kimi,
    MiniMax,
    Grok,
    Mistral,
}

/// 采样参数（Temperature / Top P / Top K），全字段可选，`None` 表示使用模型最佳默认。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SamplingParams {
    /// 0 ~ 2，留空用模型最佳默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// 0 ~ 1，留空用模型最佳默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    /// 1 ~ 100，留空用模型最佳默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
}

/// 模型能力 + 可调模型元信息（对齐「自定义模型」表单字段）。
///
/// 输出品类统一收敛到 `kind: ModelKind` 枚举（Chat/Embedding/Reranker/ImageGeneration/VideoGeneration/AudioGeneration），
/// 不再使用 `image_generation / video_generation / audio_generation` 三个散列 bool 字段：
/// 「Chat + 生图」等组合场景通过 `tools=true` + 工具调用（DALL·E等）表达，独立文生图模型则 kind=ImageGeneration。
/// 窗口、轮数、思考模式、采样等是「每个模型可调」的元信息，同样放在能力表里。
/// 线契约：作为请求体（POST /v1/models、PATCH /v1/models/{id}）接收时允许
/// **部分对象**——前端「高级配置」只提交用户改过的字段。五个 bool 带
/// `#[serde(default)]`（缺省 false，与 [`Default::default`] 一致），缺失不再
/// 导致反序列化失败（曾致 axum 422）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub vision: bool,
    /// 原生 PDF 摄取。
    #[serde(default)]
    pub pdf: bool,
    #[serde(default)]
    pub parallel_tool_calls: bool,
    #[serde(default)]
    pub streaming: bool,
    /// 流式 usage 回传开关（per-route 兼容性声明，对齐 dsh `streamOptions.includeUsage`）：
    /// 部分网关不认 `stream_options.include_usage` 导致 4xx，可按模型条目关闭。
    /// 缺省 true；sync 自动发现不覆盖此字段（属用户配置面）。
    #[serde(default = "default_true")]
    pub stream_usage: bool,

    /// 上下文输入窗口（token），留空回退静态能力表/默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_input: Option<u32>,
    /// 上下文输出窗口（token，即 max_output_tokens 的推荐值），留空回退默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_output: Option<u32>,
    /// 工具调用最大轮数（agent loop 上限），留空使用引擎默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_rounds: Option<u32>,
    /// 采样参数（留空使用引擎/模型默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<SamplingParams>,
    /// 模型系列（影响 Prompt 模板与超参）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<ModelFamily>,
    /// 模型类型 / 输出品类。`None` 表示由后端启发式推断（默认 Chat）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ModelKind>,
    /// 推理 token 档位（仅 DashScope `model_info` 显式提供时填充；生图/视频/ASR/TTS
    /// 模型为 `None`，不做任何推断）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningCaps>,
    /// 模型级默认思考强度（模型管理可配置；`None` 跟随模型默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// 模型级推理档位声明（对齐 dsh `reasoningEfforts` / OpenRouter 归一层）：
    /// key = 抽象档位，value = 该档位的线协议拼写。`None`（缺省）= 枚举名即
    /// 线协议值；`Some(map)` = 仅声明的档位可用，未声明档位渲染期 fail-loud。
    /// off 不进映射。探测（`reasoning.supported_efforts`）或用户编辑写入，
    /// 用户显式配置永远优先于探测预填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<BTreeMap<ReasoningEffort, String>>,
    /// 思考开关的线协议形态（per-route，ADR-001）：`None`（缺省）→ 渲染层按
    /// [`ThinkingFormat::DeepSeek`] 处理，即改动前行为。写错的表现是「请求成功
    /// 但仍在思考」，只能从延迟观测发现。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_format: Option<ThinkingFormat>,
}

/// `stream_usage` 的 serde 缺省值（缺省开启，usage 末端帧驱动账准门控）。
#[must_use]
pub const fn default_true() -> bool {
    true
}

/// 手写 Default：与派生语义一致（bool 全 false），唯 `stream_usage` 缺省 true——
/// usage 末端帧是压缩门控的 usage 锚点来源，缺省开启对齐 dsh includeUsage。
impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,
            sampling: None,
            family: None,
            kind: None,
            reasoning: None,
            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
        }
    }
}

/// 推理 token 档位（对齐 DashScope `model_info` 的 reasoning 字段）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ReasoningCaps {
    /// `max_reasoning_tokens`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// `reasoning_max_input_tokens`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u32>,
    /// `reasoning_max_output_tokens`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u32>,
}

impl ModelCapabilities {
    pub const fn new(
        tools: bool,
        vision: bool,
        pdf: bool,
        parallel_tool_calls: bool,
        streaming: bool,
    ) -> Self {
        Self {
            tools,
            vision,
            pdf,
            parallel_tool_calls,
            streaming,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: None,
            reasoning: None,
        }
    }

    /// embedding 模型壳：不具备聊天相关能力，kind=Embedding。
    pub const fn embedding() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::Embedding),
            reasoning: None,
        }
    }

    /// reranker 模型壳。
    pub const fn reranker() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::Reranker),
            reasoning: None,
        }
    }

    /// 原生图像生成模型壳（Flux / Stable Diffusion / DALL-E 独立 等）。
    pub const fn image_generation() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::ImageGeneration),
            reasoning: None,
        }
    }

    /// 原生视频生成模型壳（Sora / Kling / Vidu / CogVideo 等）。
    pub const fn video_generation() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::VideoGeneration),
            reasoning: None,
        }
    }

    /// 原生音乐生成模型壳（MusicGen / Suno 等）。
    /// TTS / ASR 细分请用独立的 `tts()` / `asr()`。
    pub const fn music_generation() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::MusicGeneration),
            reasoning: None,
        }
    }

    /// 原生 3D 生成模型壳。
    pub const fn three_d_generation() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::ThreeDGeneration),
            reasoning: None,
        }
    }

    /// 实时对话 / 实时多模态模型壳。
    pub const fn realtime_chat() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::RealtimeChat),
            reasoning: None,
        }
    }

    /// 实时语音识别模型壳。
    pub const fn realtime_asr() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::RealtimeAsr),
            reasoning: None,
        }
    }

    /// 实时语音合成模型壳。
    pub const fn realtime_tts() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::RealtimeTts),
            reasoning: None,
        }
    }

    /// 实时语音翻译模型壳。
    pub const fn realtime_audio_translate() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::RealtimeAudioTranslate),
            reasoning: None,
        }
    }

    /// 自动语音识别（Audio → Text）模型壳（Whisper / FunASR / Qwen3-ASR 等）。
    pub const fn asr() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::Asr),
            reasoning: None,
        }
    }

    /// 文本转语音合成（TTS，Text → Audio）模型壳。
    /// CosyVoice / Fish-Speech / Chat-TTS / Qwen3-TTS。
    pub const fn tts() -> Self {
        Self {
            tools: false,
            vision: false,
            pdf: false,
            parallel_tool_calls: false,
            streaming: false,
            stream_usage: true,
            context_window_input: None,
            context_window_output: None,
            max_tool_rounds: None,

            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            sampling: None,
            family: None,
            kind: Some(ModelKind::Tts),
            reasoning: None,
        }
    }

    /// 最终生效 kind：显式覆盖 > 名称启发式（Embedding/Reranker/Image/Video/Audio 生成关键词）> 默认 Chat。
    pub fn effective_kind(&self, model: &str) -> ModelKind {
        if let Some(k) = self.kind {
            return k;
        }
        // 统一剥掉 provider 前缀（既支持 `provider:model` 冒号，也支持 `provider/model` 斜杠），
        // 再对裸模型名做品类关键词启发式。
        let bare = model.rsplit(':').next().unwrap_or(model);
        let name = bare.rsplit('/').next().unwrap_or(bare).to_ascii_lowercase();

        // 1) Embedding
        if name.contains("embed")
            || (name.contains("bge") && !name.contains("rerank") && !name.contains("ranker"))
            || (name.contains("gte") && !name.contains("rerank"))
            || name.contains("m3e")
            || name.starts_with("text-embedding")
            || name.contains("e5-large")
            || name.contains("e5-base")
        {
            return ModelKind::Embedding;
        }
        // 2) Reranker
        if name.contains("rerank") || name.contains("colbert") || name.contains("ranker") {
            return ModelKind::Reranker;
        }
        // 3) 视频（判断在前：避免 "wan-video" 被 "wan-" 提前吞入 image）
        if name.contains("sora")
            || name.contains("kling")
            || name.contains("vidu")
            || name.contains("hailuo")
            || name.contains("cogvideo")
            || name.contains("svd")
            || name.contains("hunyuan-video")
            || name.contains("lumen")
            || name.contains("wan-") && name.contains("video")
            || name.contains("video")
        {
            return ModelKind::VideoGeneration;
        }
        // 4) 图像
        if name.contains("flux")
            || name.contains("stable-diffusion")
            || name.contains("sdxl")
            || name.contains("dall-e")
            || name.contains("cogview")
            || name.contains("kolors")
            || name.contains("sd-") && !name.contains("turbo")
        {
            return ModelKind::ImageGeneration;
        }
        // 5) 音频三类（按方向区分）：
        //   a) ASR：whisper / funasr / paraformer / sense-voice / speech2text / stt / asr
        if name.contains("whisper")
            || name.contains("funasr")
            || name.contains("paraformer")
            || name.contains("sense-voice")
            || name.ends_with("-asr")
            || name.contains("asr-")
            || name.contains("qwen3-asr")
            || name.contains("speech-to-text")
            || name.contains("speech2text")
            || name.contains("-stt") && !name.contains("text-to-speech")
        {
            return ModelKind::Asr;
        }
        //   b) TTS：tts / text-to-speech / cosyvoice / fish-speech / chat-tts / bark / edge-tts
        //      以及 MiniMax 风格的 `speech-*` 前缀（如 speech-02-hd / speech-2.8-turbo）。
        if name.contains("cosyvoice")
            || name.contains("fish-speech")
            || name.contains("chat-tts")
            || name.contains("edge-tts")
            || name.ends_with("-tts")
            || name.contains("text-to-speech") && !name.contains("speech-to-text")
            || name.contains("bark")
            || name.starts_with("speech-")
        {
            return ModelKind::Tts;
        }
        //   c) MusicGeneration：音乐/通用音频生成
        if name.contains("musicgen")
            || name.contains("suno")
            || name.contains("audio-ldm")
            || name.contains("music-sdxl")
            || name.contains("audioldm")
        {
            return ModelKind::MusicGeneration;
        }

        ModelKind::Chat
    }

    pub fn is_embedding(&self, model: &str) -> bool {
        matches!(self.effective_kind(model), ModelKind::Embedding)
    }

    pub fn is_reranker(&self, model: &str) -> bool {
        matches!(self.effective_kind(model), ModelKind::Reranker)
    }

    /// 全功能（Claude / Gemini / 现代 GPT）。
    pub const fn full() -> Self {
        Self::new(true, true, true, true, true)
    }

    /// OpenAI 兼容厂商（DeepSeek / GLM / Kimi / Qwen / xAI / Mistral 等）：工具+流式+并行，无视觉。
    pub const fn compat_text() -> Self {
        Self::new(true, false, false, true, true)
    }

    /// 保守默认：工具+流式，无并行。
    pub const fn conservative() -> Self {
        Self::new(true, false, false, false, true)
    }
}

/// 精选模型精确能力表。
///
/// Key 为完整路由 ID（含 provider 前缀），未列入的模型回退到启发式。
/// `_AGENTIC` = 工具+并行+流式，无视觉/PDF（OpenAI 兼容厂商）。
/// `_AGENTIC_VISION` = 全功能（原生视觉+PDF）。
const _AGENTIC: ModelCapabilities = ModelCapabilities::compat_text();
const _AGENTIC_VISION: ModelCapabilities = ModelCapabilities::full();

/// 精选模型能力映射（精确 ID → 能力）。表很小，线性查找即可。
static MATRIX: &[(&str, ModelCapabilities)] = &[
    // 原生三家（OpenAI / Anthropic / Gemini）：全功能。
    ("openai:gpt-5.6-sol", _AGENTIC_VISION),
    ("openai:gpt-5.6-terra", _AGENTIC_VISION),
    ("openai:gpt-5.6-luna", _AGENTIC_VISION),
    ("openai:gpt-5.5", _AGENTIC_VISION),
    ("anthropic:claude-opus-4-8", _AGENTIC_VISION),
    ("anthropic:claude-sonnet-4-6", _AGENTIC_VISION),
    ("anthropic:claude-haiku-4-5", _AGENTIC_VISION),
    ("gemini:gemini-3.1-pro-preview", _AGENTIC_VISION),
    ("gemini:gemini-3.6-flash", _AGENTIC_VISION),
    ("gemini:gemini-2.5-pro", _AGENTIC_VISION),
    ("gemini:gemini-2.5-flash", _AGENTIC_VISION),
    // OpenAI 兼容厂商：工具+并行+流式，无视觉/PDF。
    ("zai:glm-5.2", _AGENTIC),
    ("deepseek:deepseek-v4-flash", _AGENTIC),
    ("deepseek:deepseek-v4-pro", _AGENTIC),
    ("kimi:kimi-k2.6", _AGENTIC),
    ("minimax:MiniMax-M2.5", _AGENTIC),
    ("qwen:qwen3-max", _AGENTIC),
    ("xai:grok-4.3", _AGENTIC),
    ("mistral:mistral-large-latest", _AGENTIC),
];

/// 根据模型名推断能力。
///
/// 接受裸模型名（`deepseek-chat`）或带 provider 前缀（`openai:gpt-4o`）。
/// 优先查精确能力表（`MATRIX`），未命中再走启发式。
pub fn capabilities_for(model: &str) -> ModelCapabilities {
    // 0) 先根据模型名启发式产出 kind，再根据 kind 决定基础能力壳。
    //    名称比较放在最前面，比 MATRIX / provider 分支都高，避免被吞入。
    //    统一剥掉 provider 前缀（既支持 `provider:model` 冒号，也支持 `provider/model` 斜杠），
    //    再对裸模型名做品类关键词启发式。
    let bare = model.rsplit(':').next().unwrap_or(model);
    let name_heur = bare.rsplit('/').next().unwrap_or(bare).to_ascii_lowercase();
    let kind_heur = if name_heur.contains("embedding")
        || name_heur.contains("embed")
        || name_heur.starts_with("text-embedding")
        || name_heur.contains("e5")
        || (name_heur.contains("bge") && !name_heur.contains("rerank") && !name_heur.contains("ranker"))
        || (name_heur.contains("gte") && !name_heur.contains("rerank"))
        || name_heur.contains("m3e")
    {
        Some(ModelKind::Embedding)
    } else if name_heur.contains("rerank") || name_heur.contains("ranker") || name_heur.contains("colbert") {
        Some(ModelKind::Reranker)
    } else if name_heur.contains("sora")
        || name_heur.contains("kling")
        || name_heur.contains("vidu")
        || name_heur.contains("hailuo")
        || name_heur.contains("cogvideo")
        || name_heur.contains("svd")
        || name_heur.contains("hunyuan-video")
        || name_heur.contains("video")
    {
        Some(ModelKind::VideoGeneration)
    } else if name_heur.contains("flux")
        || name_heur.contains("stable-diffusion")
        || name_heur.contains("sdxl")
        || name_heur.contains("dall-e")
        || name_heur.contains("cogview")
        || name_heur.contains("kolors")
    {
        Some(ModelKind::ImageGeneration)
    } else if name_heur.contains("tts")
        || name_heur.contains("cosyvoice")
        || name_heur.contains("fish-speech")
        || name_heur.contains("chat-tts")
        || name_heur.contains("edge-tts")
        || name_heur.contains("bark")
        || name_heur.contains("text-to-speech")
        || name_heur.starts_with("speech-")
    {
        Some(ModelKind::Tts)
    } else if name_heur.contains("asr")
        || name_heur.contains("whisper")
        || name_heur.contains("funasr")
        || name_heur.contains("paraformer")
        || name_heur.contains("sense-voice")
        || name_heur.contains("speech-to-text")
        || name_heur.contains("speech2text")
        || name_heur.contains("stt")
    {
        Some(ModelKind::Asr)
    } else if name_heur.contains("musicgen")
        || name_heur.contains("suno")
        || name_heur.contains("audio-ldm")
    {
        Some(ModelKind::MusicGeneration)
    } else {
        None
    };
    match kind_heur {
        Some(ModelKind::Embedding) => return ModelCapabilities::embedding(),
        Some(ModelKind::Reranker) => return ModelCapabilities::reranker(),
        Some(ModelKind::ImageGeneration) => return ModelCapabilities::image_generation(),
        Some(ModelKind::VideoGeneration) => return ModelCapabilities::video_generation(),
        Some(ModelKind::MusicGeneration) => return ModelCapabilities::music_generation(),
        Some(ModelKind::ThreeDGeneration) => return ModelCapabilities::three_d_generation(),
        Some(ModelKind::RealtimeChat) => return ModelCapabilities::realtime_chat(),
        Some(ModelKind::RealtimeAsr) => return ModelCapabilities::realtime_asr(),
        Some(ModelKind::RealtimeTts) => return ModelCapabilities::realtime_tts(),
        Some(ModelKind::RealtimeAudioTranslate) => {
            return ModelCapabilities::realtime_audio_translate()
        }
        Some(ModelKind::Asr) => return ModelCapabilities::asr(),
        Some(ModelKind::Tts) => return ModelCapabilities::tts(),
        // 名称启发式判定为 Chat（当前 if-else 链不会产生 Some(Chat)，这里留作穷举）。
        Some(ModelKind::Chat) => {}
        None => {}
    }

    // 1) 精确能力表：带 provider 前缀的完整路由 ID 优先匹配。
    if let Some((_, caps)) = MATRIX.iter().find(|(id, _)| *id == model) {
        return caps.clone();
    }
    let (provider, name) = match model.split_once(':') {
        Some((p, n)) => (p.to_ascii_lowercase(), n.to_ascii_lowercase()),
        None => (String::new(), model.to_ascii_lowercase()),
    };

    // Ollama 本地模型：工具可用（我们只指向支持工具的模型），其余保守。
    if provider == "ollama" {
        return ModelCapabilities::new(true, false, false, false, true);
    }

    // Claude / Gemini 原生：全功能。
    if provider == "anthropic"
        || provider == "gemini"
        || name.starts_with("claude")
        || name.starts_with("gemini")
    {
        let mut caps = ModelCapabilities::full();
        if provider == "anthropic" || name.starts_with("claude") {
            caps.family = Some(ModelFamily::Claude);
        } else {
            caps.family = Some(ModelFamily::Gemini3);
        }
        return caps;
    }

    // 现代 OpenAI GPT：全功能。
    if name.starts_with("gpt-5") || name.starts_with("gpt-4") {
        let mut caps = ModelCapabilities::full();
        if name.starts_with("gpt-5") {
            caps.family = Some(ModelFamily::Gpt5);
        }
        return caps;
    }

    // OpenAI 推理模型：工具 + 流式，并行受限。
    if name.starts_with("o1") || name.starts_with("o3") || name.starts_with("o4") {
        let mut caps = ModelCapabilities::new(true, false, false, false, true);
        caps.family = Some(ModelFamily::Gpt5);
        caps.kind = Some(ModelKind::Chat);
        return caps;
    }

    // OpenAI 兼容厂商文本旗舰：工具 + 并行 + 流式，视觉留待探测。
    if ["deepseek", "glm", "kimi", "minimax", "qwen", "grok", "mistral"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        let family = if name.starts_with("deepseek") {
            Some(ModelFamily::Deepseek4)
        } else if name.starts_with("glm") {
            Some(ModelFamily::Glm)
        } else if name.starts_with("kimi") {
            Some(ModelFamily::Kimi)
        } else if name.starts_with("minimax") {
            Some(ModelFamily::MiniMax)
        } else if name.starts_with("qwen") {
            Some(ModelFamily::Qwen)
        } else if name.starts_with("grok") {
            Some(ModelFamily::Grok)
        } else if name.starts_with("mistral") {
            Some(ModelFamily::Mistral)
        } else {
            None
        };

        // Qwen 3.5 系列支持视觉（实测 48/v1 的 Qwen3.5-122B-A10B 可读图）。
        // 模型名形如 `Qwen/Qwen3.5-122B-A10B`，小写后为 `qwen/qwen3.5-...`。
        let mut caps = if name.contains("qwen3") {
            ModelCapabilities::new(true, true, false, true, true)
        } else {
            ModelCapabilities::compat_text()
        };
        caps.family = family;
        caps.kind = Some(ModelKind::Chat);
        return caps;
    }

    ModelCapabilities::conservative()
}

/// 精选模型上下文窗口（token）：(input, output)。
///
/// Key 为完整路由 ID；未列入时回退 `DEFAULT_CONTEXT_WINDOW_INPUT/OUTPUT`。
/// 数值整理自各厂商官方规格，落地时以实际文档为准。
static CONTEXT_WINDOWS: &[(&str, u32, u32)] = &[
    // OpenAI GPT-5.x
    ("openai:gpt-5.6-sol", 400_000, 32_000),
    ("openai:gpt-5.6-terra", 400_000, 32_000),
    ("openai:gpt-5.6-luna", 400_000, 32_000),
    ("openai:gpt-5.5", 400_000, 32_000),
    // Anthropic Claude 4.x
    ("anthropic:claude-opus-4-8", 200_000, 8_192),
    ("anthropic:claude-sonnet-4-6", 200_000, 8_192),
    ("anthropic:claude-haiku-4-5", 200_000, 8_192),
    // Gemini
    ("gemini:gemini-3.1-pro-preview", 1_000_000, 128_000),
    ("gemini:gemini-3.6-flash", 1_000_000, 128_000),
    ("gemini:gemini-2.5-pro", 1_000_000, 128_000),
    ("gemini:gemini-2.5-flash", 1_000_000, 128_000),
    // Z AI / GLM
    ("zai:glm-5.2", 128_000, 32_000),
    // DeepSeek
    ("deepseek:deepseek-v4-flash", 64_000, 16_000),
    ("deepseek:deepseek-v4-pro", 128_000, 32_000),
    // Kimi
    ("kimi:kimi-k2.6", 128_000, 32_000),
    // MiniMax
    ("minimax:MiniMax-M2.5", 200_000, 32_000),
    // Qwen
    ("qwen:qwen3-max", 128_000, 32_000),
    // xAI Grok
    ("xai:grok-4.3", 200_000, 32_000),
    // Mistral
    ("mistral:mistral-large-latest", 128_000, 32_000),
];

/// 默认上下文输入窗口：未命中时回退 200K。
pub const DEFAULT_CONTEXT_WINDOW_INPUT: u32 = 200_000;
/// 默认上下文输出窗口：未命中时回退 20K。
pub const DEFAULT_CONTEXT_WINDOW_OUTPUT: u32 = 20_000;

/// 取某模型的上下文（输入窗口，输出窗口），区分命中与未命中（窗口契约阶段 B：
/// 来源显式化，未命中由调用方走 Default 告警留痕，不静默当命中数字用）。
///
/// 解析优先级：
/// 1) 精确匹配路由 ID（`CONTEXT_WINDOWS`）；
/// 2) 裸模型名匹配 `CONTEXT_WINDOWS`；
/// 3) `None`（未命中）。
pub fn static_context_windows_for(model: &str) -> Option<(u32, u32)> {
    if let Some((_, input, output)) = CONTEXT_WINDOWS.iter().find(|(id, _, _)| *id == model) {
        return Some((*input, *output));
    }
    let bare = model.split_once(':').map(|(_, n)| n).unwrap_or(model);
    CONTEXT_WINDOWS
        .iter()
        .find(|(id, _, _)| id.split_once(':').map(|(_, n)| n) == Some(bare))
        .map(|(_, input, output)| (*input, *output))
}

/// 取某模型的上下文（输入窗口，输出窗口）；未命中回退默认值。
pub fn context_windows_for(model: &str) -> (u32, u32) {
    static_context_windows_for(model).unwrap_or((DEFAULT_CONTEXT_WINDOW_INPUT, DEFAULT_CONTEXT_WINDOW_OUTPUT))
}

/// 生效能力单源视图（P2-c-1）：条目显式能力 > kind 派生 > 静态启发式兜底。
///
/// 收敛原先并行的两条能力判定路径（`capabilities_for` 纯静态猜测 +
/// `ModelEntry::to_capabilities` 纯显式读取），保证路由 / 能力查询 / 窗口
/// 查询等读路径对同一模型条目判定一致：
/// 1. 条目显式能力优先（用户编辑 / 供应商官方字段归一化结果）；
/// 2. 主分类 kind 以条目为准收敛（kind 派生层）；
/// 3. 条目完全未携带能力信息时（`capabilities` 为 `None`），按模型 id 静态
///    启发式补齐布尔能力面与系列，避免全空能力误导运行期门禁判定。
pub fn effective_for(entry: &ModelEntry) -> ModelCapabilities {
    // 1) 条目显式能力。
    let mut caps = entry.capabilities.clone().unwrap_or_default();
    // 2) kind 派生：主分类以条目为准（用户编辑 / 供应商报告的 kind 收敛）。
    caps.kind = Some(entry.kind);
    // 窗口：条目元数据（供应商报告）优先，避免被启发式覆盖。
    if caps.context_window_input.is_none() {
        caps.context_window_input = entry.context_window;
    }
    if caps.context_window_output.is_none() {
        caps.context_window_output = entry.output_tokens;
    }
    // 3) 静态启发式兜底：仅当条目无显式 capabilities 时启用（同步目录
    //    未归一化出能力字段的记录）；系列仅当条目显式提供时填充不做推断。
    if entry.capabilities.is_none() {
        let fallback = capabilities_for(&entry.id);
        caps.tools = fallback.tools;
        caps.vision = fallback.vision;
        caps.pdf = fallback.pdf;
        caps.parallel_tool_calls = fallback.parallel_tool_calls;
        caps.streaming = fallback.streaming;
        caps.family = fallback.family;
    }
    caps
}

/// 解析 OpenAI 兼容网关 `/models` 条目 → (统一 ModelKind, ModelCapabilities)。
///
/// 只做「纯数据推理」：不发请求，不持状态，与具体 Provider（openai_compat / 其他）解耦。
/// Provider 层负责 HTTP 拉取 JSON，然后把 `(id, entry_value)` 交给这里统一解析。
///
/// 兼容的网关字段（多套风格合并处理）：
/// - 48/v1：`model_type` / `modality_tags` / `config.support_tool_calling`
/// - kimi：`supports_image_in`
/// - openrouter：`architecture.input_modalities` / `object_modalities`
pub fn parse_remote_model_entry(
    id: &str,
    entry: &serde_json::Value,
) -> (ModelKind, ModelCapabilities) {
    use serde_json::Value;
    let model_type = entry.get("model_type").and_then(Value::as_str).unwrap_or("");
    let modality = entry
        .get("modality_tags")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    let support_tool = entry
        .get("config")
        .and_then(|c| c.get("support_tool_calling"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let arch_inputs = entry
        .get("architecture")
        .and_then(|a| a.get("input_modalities"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    let arch_outputs = entry
        .get("architecture")
        .and_then(|a| a.get("output_modalities"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();

    // —— 第一步：确定统一 kind（从强标记字段 model_type / 输入输出模态 推断）。
    let kind_from_fields = {
        let t = model_type.to_ascii_lowercase();
        if t.contains("embedding") || t.contains("embed") {
            Some(ModelKind::Embedding)
        } else if t.contains("rerank") || t.contains("rank") {
            Some(ModelKind::Reranker)
        } else if arch_outputs.iter().any(|s| s.eq_ignore_ascii_case("image"))
            || t.contains("image-gen")
            || t.contains("image_generation")
            || modality.iter().any(|s| s.eq_ignore_ascii_case("image_generation"))
        {
            Some(ModelKind::ImageGeneration)
        } else if arch_outputs.iter().any(|s| s.eq_ignore_ascii_case("video"))
            || t.contains("video-gen")
            || t.contains("video_generation")
            || modality.iter().any(|s| s.eq_ignore_ascii_case("video_generation"))
        {
            Some(ModelKind::VideoGeneration)
        } else if t.contains("asr")
            || t.contains("speech-to-text")
            || t.contains("speech2text")
            || t == "stt"
            || arch_inputs.iter().any(|s| s.eq_ignore_ascii_case("audio"))
                && arch_outputs.iter().any(|s| s.eq_ignore_ascii_case("text"))
        {
            Some(ModelKind::Asr)
        } else if t.contains("tts")
            || t.contains("text-to-speech")
            || arch_inputs.iter().any(|s| s.eq_ignore_ascii_case("text"))
                && arch_outputs.iter().any(|s| s.eq_ignore_ascii_case("audio"))
        {
            // TTS 优先级比"通用 AudioGeneration"高，先判。
            Some(ModelKind::Tts)
        } else if arch_outputs.iter().any(|s| s.eq_ignore_ascii_case("audio"))
            || modality.iter().any(|s| s.eq_ignore_ascii_case("audio_generation"))
            || t.contains("music")
        {
            Some(ModelKind::MusicGeneration)
        } else if !model_type.is_empty() {
            // llm / chat / vision / multimodal / ocr / audio-理解 一律视作 Chat 主品类（vision 独立处理）。
            Some(ModelKind::Chat)
        } else {
            None
        }
    };

    // —— 第二步：按模型名启发式（gateway 不带字段时兜底，同时保证 embedding/rerank 不被漏）。
    let idl = id.to_ascii_lowercase();
    let kind_from_name = {
        if idl.contains("embedding")
            || idl.starts_with("text-embed")
            || idl.contains("-embed")
            || (idl.contains("bge") && !(idl.contains("rerank") || idl.contains("ranker")))
            || (idl.contains("gte") && !idl.contains("rerank"))
            || idl.contains("m3e")
            || idl.starts_with("text-embedding")
        {
            Some(ModelKind::Embedding)
        } else if idl.contains("rerank") || idl.contains("ranker") || idl.contains("colbert") {
            Some(ModelKind::Reranker)
        } else if idl.contains("sora")
            || idl.contains("kling")
            || idl.contains("vidu")
            || idl.contains("hailuo")
            || idl.contains("cogvideo")
            || idl.contains("svd")
            || idl.contains("hunyuan-video")
            || idl.contains("video")
        {
            Some(ModelKind::VideoGeneration)
        } else if idl.contains("flux")
            || idl.contains("stable-diffusion")
            || idl.contains("sdxl")
            || idl.contains("sd-turbo")
            || idl.starts_with("dall-e")
            || idl.contains("gpt-image")
            || idl.contains("cogview")
            || idl.contains("kolors")
            || idl.ends_with("-image") && !idl.starts_with("qwen")
            || idl.contains("wan") && idl.contains("image")
        {
            Some(ModelKind::ImageGeneration)
        } else if idl.contains("tts")
            || idl.contains("cosyvoice")
            || idl.contains("fish-speech")
            || idl.contains("chat-tts")
            || idl.contains("edge-tts")
            || idl.contains("bark")
            || idl.contains("text-to-speech") && !idl.contains("speech-to-text")
        {
            Some(ModelKind::Tts)
        } else if idl.contains("asr")
            || idl.contains("whisper")
            || idl.contains("funasr")
            || idl.contains("paraformer")
            || idl.contains("sense-voice")
            || idl.contains("speech-to-text")
            || idl.contains("speech2text")
            || idl.contains("stt") && !idl.contains("text-to-speech")
        {
            Some(ModelKind::Asr)
        } else if idl.contains("musicgen")
            || idl.contains("suno")
            || idl.contains("audio-ldm")
            || idl.contains("audioldm")
        {
            Some(ModelKind::MusicGeneration)
        } else {
            None
        }
    };

    // 最终 kind：显式字段 > 名称启发式 > Chat。embedding/reranker/asr/tts 名称分支必须优先压过字段误判。
    let kind = match (kind_from_name, kind_from_fields) {
        (Some(ModelKind::Embedding), _) | (_, Some(ModelKind::Embedding)) => ModelKind::Embedding,
        (Some(ModelKind::Reranker), _) | (_, Some(ModelKind::Reranker)) => ModelKind::Reranker,
        (Some(ModelKind::Asr), _) | (_, Some(ModelKind::Asr)) => ModelKind::Asr,
        (Some(ModelKind::Tts), _) | (_, Some(ModelKind::Tts)) => ModelKind::Tts,
        (Some(k), _) => k,
        (_, Some(k)) => k,
        (None, None) => ModelKind::Chat,
    };

    // —— 第三步：布尔能力 vision / tools / pdf / parallel / streaming。
    // 非 Chat 品类直接走专用壳（不参与对话能力）。
    let vision = matches!(kind, ModelKind::Chat)
        && (model_type.eq_ignore_ascii_case("vision")
            || modality.iter().any(|t| t.eq_ignore_ascii_case("image"))
            || arch_inputs.iter().any(|t| t.eq_ignore_ascii_case("image"))
            || entry
                .get("supports_image_in")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || model_id_suggests_vision(id));

    match kind {
        ModelKind::Embedding => (kind, ModelCapabilities::embedding()),
        ModelKind::Reranker => (kind, ModelCapabilities::reranker()),
        ModelKind::ImageGeneration => (kind, ModelCapabilities::image_generation()),
        ModelKind::VideoGeneration => (kind, ModelCapabilities::video_generation()),
        ModelKind::MusicGeneration => (kind, ModelCapabilities::music_generation()),
        ModelKind::ThreeDGeneration => (kind, ModelCapabilities::three_d_generation()),
        ModelKind::RealtimeChat => (kind, ModelCapabilities::realtime_chat()),
        ModelKind::RealtimeAsr => (kind, ModelCapabilities::realtime_asr()),
        ModelKind::RealtimeTts => (kind, ModelCapabilities::realtime_tts()),
        ModelKind::RealtimeAudioTranslate => (kind, ModelCapabilities::realtime_audio_translate()),
        ModelKind::Asr => (kind, ModelCapabilities::asr()),
        ModelKind::Tts => (kind, ModelCapabilities::tts()),
        ModelKind::Chat => {
            let mut caps = ModelCapabilities::new(
                support_tool,
                vision,
                false,
                support_tool, // 工具支持时默认允许并行
                true,         // 流式默认开启
            );
            caps.kind = Some(ModelKind::Chat);
            // 对常见前缀注入 family（和 capabilities_for 保持一致）。
            let n = id.rsplit(':').next().unwrap_or(id).to_ascii_lowercase();
            caps.family = if n.starts_with("gpt") || n.starts_with("o1") || n.starts_with("o3") || n.starts_with("o4") {
                Some(ModelFamily::Gpt5)
            } else if n.starts_with("claude") {
                Some(ModelFamily::Claude)
            } else if n.starts_with("gemini") {
                Some(ModelFamily::Gemini3)
            } else if n.starts_with("deepseek") {
                Some(ModelFamily::Deepseek4)
            } else if n.starts_with("glm") {
                Some(ModelFamily::Glm)
            } else if n.starts_with("kimi") || n.starts_with("moonshot") {
                Some(ModelFamily::Kimi)
            } else if n.starts_with("minimax") {
                Some(ModelFamily::MiniMax)
            } else if n.starts_with("qwen") {
                Some(ModelFamily::Qwen)
            } else if n.starts_with("grok") {
                Some(ModelFamily::Grok)
            } else if n.starts_with("mistral") {
                Some(ModelFamily::Mistral)
            } else {
                None
            };
            // 探测预填：解析声明性 `reasoning.supported_efforts`（OpenRouter 形态，
            // 见 parse_supported_efforts）；无元数据时保持 None（枚举名透传兜底）。
            // 仅填空——上游合并时以用户显式 caps 为权威，绝不覆盖用户配置。
            caps.reasoning_efforts = parse_supported_efforts(entry);
            (kind, caps)
        }
    }
}

/// 解析 OpenRouter 形态的声明性档位元数据：`reasoning.supported_efforts`。
///
/// 映射规则（设计 §4.3 来源 A）：`low/medium/high/xhigh/max` 同名收录（线协议
/// 拼写 = 档位名）；`minimal` 在 `low` 缺席时收录为 `low: "minimal"`；`none`
/// 表示可关思考（off 恒可用，无需配置）；未知值忽略。无可映射条目时返回
/// `None`（= 无声明，枚举名透传兜底）。纯函数：不发探测请求。
fn parse_supported_efforts(
    entry: &serde_json::Value,
) -> Option<BTreeMap<ReasoningEffort, String>> {
    use serde_json::Value;
    let efforts = entry
        .get("reasoning")
        .and_then(|r| r.get("supported_efforts"))
        .and_then(Value::as_array)?;
    let mut map: BTreeMap<ReasoningEffort, String> = BTreeMap::new();
    let mut has_minimal = false;
    for value in efforts.iter().filter_map(Value::as_str) {
        match value {
            "low" => {
                map.insert(ReasoningEffort::Low, "low".into());
            }
            "medium" => {
                map.insert(ReasoningEffort::Medium, "medium".into());
            }
            "high" => {
                map.insert(ReasoningEffort::High, "high".into());
            }
            "xhigh" => {
                map.insert(ReasoningEffort::Xhigh, "xhigh".into());
            }
            "max" => {
                map.insert(ReasoningEffort::Max, "max".into());
            }
            "minimal" => has_minimal = true,
            _ => {}
        }
    }
    if !map.contains_key(&ReasoningEffort::Low) && has_minimal {
        map.insert(ReasoningEffort::Low, "minimal".into());
    }
    (!map.is_empty()).then_some(map)
}

/// 从模型名推断所属系列（用于 Prompt 模板/超参预设）。
///
/// 对齐 `parse_remote_model_entry` / `capabilities_for` 内的系列推断：按裸名前缀
/// 命中 gpt/o1/o3/o4、claude、gemini、deepseek、glm、kimi/moonshot、minimax、
/// qwen、grok、mistral；未命中返回 `None`。
pub fn infer_family(id: &str) -> Option<ModelFamily> {
    let n = id.rsplit(':').next().unwrap_or(id).to_ascii_lowercase();
    if n.starts_with("gpt") || n.starts_with("o1") || n.starts_with("o3") || n.starts_with("o4") {
        Some(ModelFamily::Gpt5)
    } else if n.starts_with("claude") {
        Some(ModelFamily::Claude)
    } else if n.starts_with("gemini") {
        Some(ModelFamily::Gemini3)
    } else if n.starts_with("deepseek") {
        Some(ModelFamily::Deepseek4)
    } else if n.starts_with("glm") {
        Some(ModelFamily::Glm)
    } else if n.starts_with("kimi") || n.starts_with("moonshot") {
        Some(ModelFamily::Kimi)
    } else if n.starts_with("minimax") {
        Some(ModelFamily::MiniMax)
    } else if n.starts_with("qwen") {
        Some(ModelFamily::Qwen)
    } else if n.starts_with("grok") {
        Some(ModelFamily::Grok)
    } else if n.starts_with("mistral") {
        Some(ModelFamily::Mistral)
    } else {
        None
    }
}

/// 按模型名推断是否「视觉理解模型（图像输入→文本）」。
///
/// 与文生图模型（flux / sdxl / dall-e / wan-image）严格区分：`qwen-image-*`、`*-vl` / `*-vision` / `*-ocr`
/// 一律是"能看图的聊天模型"，落在 Chat 主品类且 vision=true。
pub fn model_id_suggests_vision(id: &str) -> bool {
    let idl = id.to_ascii_lowercase();
    if idl.contains("audio")
        || idl.contains("asr")
        || idl.contains("tts")
        || idl.contains("video")
        || idl.contains("whisper")
        || idl.contains("funasr")
        || idl.contains("sense-voice")
        || idl.contains("suno")
        || idl.contains("musicgen")
        || idl.contains("flux")
        || idl.contains("stable-diffusion")
        || idl.contains("sdxl")
        || idl.starts_with("dall-e")
        || idl.contains("cogview")
        || idl.contains("kolors")
    {
        return false;
    }
    idl.contains("-image-")
        || idl.starts_with("qwen-image")
        || idl.contains("-vl")
        || idl.contains("-vision")
        || idl.contains("-ocr")
        || idl.starts_with("qwen-vl")
        || idl.starts_with("qwen3-vl")
}

#[cfg(test)]
#[path = "capabilities_tests.rs"]
mod tests;
