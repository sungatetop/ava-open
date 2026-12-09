//! TTS 引擎统一接口：云端（一期）与本地（二期 Kokoro）各提供一个实现。
//!
//! 对齐规范：异步方法用原生 RPITIT 显式声明 future 的 `Send` 约束，
//! 不用 `#[async_trait]` / `#[allow(async_fn_in_trait)]`。

use crate::tts::TtsError;

/// TTS 引擎统一接口。
///
/// 实现方预期：一期云端 [`crate::tts::dash_sse::DashSseCloudTts`]；二期本地 Kokoro
/// （sherpa-onnx，见 docs/ava-audio/design/ava-tts-design.md §1.2）。实现必须保证返回的
/// [`SynthesizedAudio::wav_bytes`] 是合法 WAV（RIFF 头完整）。
pub trait TtsEngine: Send + Sync {
    /// 整段合成：文本 → 完整 WAV。
    fn synthesize(
        &self,
        text: &str,
        opts: &SynthOptions,
    ) -> impl std::future::Future<Output = Result<SynthesizedAudio, TtsError>> + Send;
}

/// 一次合成的结果：完整 WAV 字节与采样率（Hz）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedAudio {
    /// 完整 WAV 字节（含 RIFF 头）。
    pub wav_bytes: Vec<u8>,
    /// 采样率（Hz，如 24000）。
    pub sample_rate: u32,
}

/// 合成选项：音色与语速。
#[derive(Debug, Clone, PartialEq)]
pub struct SynthOptions {
    /// 音色（如 `longanyang`）。
    pub voice: String,
    /// 语速倍率，1.0 = 正常（DashScope `rate` 参数，0.5–2.0）。
    pub speed: f32,
}

impl Default for SynthOptions {
    fn default() -> Self {
        Self { voice: "longanyang".to_owned(), speed: 1.0 }
    }
}
