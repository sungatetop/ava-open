//! TTS 子域（ava-audio::tts）：文本 → 语音。
//!
//! 低层可测试模块：不依赖 `ava-providers` / `ava-transcript` / `tauri`，不读环境变量——
//! base_url、api_key 由调用方（ava-server）注入。
//!
//! 能力模型（docs/ava-audio/design/ava-tts-design.md §2）：
//! - T1 整段合成（一期·云）：文本 → WAV，实现方 [`dash_sse::DashSseCloudTts`]（HTTP SSE）；
//! - T2 流式合成（P2·WS 线）与 T3 本地引擎（P5·Kokoro）后续接入同一 [`TtsEngine`]。

pub mod dash_sse;
pub mod dash_ws;
pub mod engine;
pub mod wav;

pub use engine::{SynthOptions, SynthesizedAudio, TtsEngine};

/// TTS 统一错误：输入无效 / 音频无效 / 鉴权失败 / 网络失败 / 上游协议错误。
#[derive(Debug, thiserror::Error)]
pub enum TtsError {
    /// 输入文本为空或超出长度限制。
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// 音频数据无效（非 WAV、不支持的编码、头损坏）。
    #[error("invalid audio: {0}")]
    InvalidAudio(String),
    /// 上游鉴权失败（HTTP 401/403）。
    #[error("authentication failed: {0}")]
    Auth(String),
    /// 网络 / 上游请求失败。
    #[error("network error: {0}")]
    Network(String),
    /// 上游协议 / 解析错误。
    #[error("upstream error: {0}")]
    Upstream(String),
    /// 本地文件 IO 失败。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
