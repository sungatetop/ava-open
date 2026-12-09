//! STT 子域（ava-audio::stt）：语音 → 文本。
//!
//! 低层可测试模块：不依赖 `ava-providers` / `ava-transcript` / `tauri`，不读环境变量——
//! base_url、api_key、模型目录均由调用方（ava-server）注入。
//!
//! 能力模型（见 docs/ava-audio/design/ava-stt-design.md §3.2）：
//! - 整段转写（听写）：WAV → 文本，实现方 `LocalSenseVoice` / `Transcriptions` / `DashChat`；
//! - 实时对话（流式）：PCM 分片 → partial/final 事件流（P5 落地）。

pub mod audio;
pub mod catalog;
pub mod cloud;
pub mod dash_chat;
pub mod dash_stream;
pub mod model_store;
pub mod realtime;
pub mod sense_voice;
pub mod transcribe;
pub mod transcriptions;
/// DashScope WS 控制帧过滤（tts 子域复用，crate 内共享）。
pub(crate) mod ws_filter;

use std::path::PathBuf;

/// STT 统一错误：网络不可达 / 鉴权失败 / 模型不存在 / 音频无效或过短 / 上游协议错误。
#[derive(Debug, thiserror::Error)]
pub enum SttError {
    /// 待识别音频无效（非 WAV、不支持的编码）或时长过短。
    #[error("invalid audio: {0}")]
    InvalidAudio(String),
    /// 本地模型未安装或未通过校验。
    #[error("model not ready: {0}")]
    ModelNotReady(String),
    /// 模型 id 不在内置目录中。
    #[error("unknown model id: {0}")]
    UnknownModel(String),
    /// 上游鉴权失败（HTTP 401/403）。
    #[error("authentication failed: {0}")]
    Auth(String),
    /// 同一模型已有下载任务在进行（单任务 CAS 占位）。
    #[error("download already in progress: {0}")]
    AlreadyDownloading(String),
    /// 下载任务已被取消；失败的下载永不覆盖已验证模型。
    #[error("download cancelled")]
    Cancelled,
    /// 网络 / 上游请求失败（下载、供应商接口）。
    #[error("network error: {0}")]
    Network(String),
    /// 本地文件 IO 失败（模型目录读写等）。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// 其他上游协议/解析错误。
    #[error("upstream error: {0}")]
    Upstream(String),
}

/// 一段待识别音频：16kHz 单声道 PCM16 的 WAV 字节。
///
/// 由调用方经 [`audio::normalize_wav`] 归一后传入；各适配器内部按需转 f32 / base64。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeAudio {
    pub wav_bytes: Vec<u8>,
}

/// 整段转写选项：语言（None = 自动检测）与可选热词/偏置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscribeOptions {
    /// BCP-47 风格语言码（如 "zh"、"en"）；None 表示自动检测。
    pub language: Option<String>,
    /// 热词 / 上下文偏置（云端走 system 消息，本地 SenseVoice 暂不消费）。
    pub prompt: Option<String>,
}

/// 本地模型安装根目录（`<AVA_HOME>/stt/models`，由调用方注入）。
#[derive(Debug, Clone)]
pub struct ModelDir(pub PathBuf);

impl ModelDir {
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}
