//! 本地 SenseVoiceSmall（sherpa-onnx INT8）整段转写（design §4.2，方案 §5-P3）。
//!
//! 推理流程对齐 dsh `speech-to-text-sensevoice`：归一 WAV → f32 → Silero VAD
//! （512 样本窗）切段 → 每段 `OfflineRecognizer`（ITN 开启）→ 按语言拼接段文本。
//! recognizer + VAD warm 缓存跨请求复用（首次构建数百 ms 级）；VAD 内部有流式
//! 状态（方法均为 `&self` 内部可变），持 `Mutex` 串行化并发请求——听写场景无
//! 吞吐压力。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineSenseVoiceModelConfig,
    SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};

use crate::stt::audio::{self, DecodedWav};
use crate::stt::catalog::{self, LocalModelEntry, LocalModelKind};
use crate::stt::transcribe::{Transcriber, WarmCache};
use crate::stt::{ModelDir, SttError, TranscribeAudio, TranscribeOptions};

/// Silero VAD 判定窗（样本数；16kHz 下 32ms，对齐 dsh `windowSize: 512`）。
const VAD_WINDOW_SIZE: usize = 512;
/// VAD 语音概率阈值（对齐 dsh `threshold: 0.5`）。
const VAD_THRESHOLD: f32 = 0.5;
/// 最短语音段时长（秒，对齐 dsh `minSpeechSeconds: 0.25`）。
const MIN_SPEECH_SECONDS: f32 = 0.25;
/// 切段所需最短静音时长（秒，对齐 dsh `minSilenceSeconds: 0.5`）。
const MIN_SILENCE_SECONDS: f32 = 0.5;
/// 单段最大时长（秒；SenseVoice 单次推理上限，对齐 dsh `segmentSeconds: 30`）。
const MAX_SPEECH_SECONDS: f32 = 30.0;

/// SenseVoice 支持的语言（BCP-47 主子标签，小写）；其余/未指定走 `"auto"`。
const SUPPORTED_LANGUAGES: [&str; 5] = ["zh", "en", "ja", "ko", "yue"];

/// BCP-47 请求语言 → SenseVoice `language` 参数：取主子标签小写，在支持集内
/// 原样使用，否则（含 `None`/`"auto"`/不支持语言）回退 `"auto"`。
fn map_language(requested: Option<&str>) -> String {
    requested
        .and_then(|code| code.split('-').next())
        .map(str::to_ascii_lowercase)
        .filter(|code| SUPPORTED_LANGUAGES.contains(&code.as_str()))
        .unwrap_or_else(|| "auto".to_owned())
}

/// 段文本拼接：CJK（zh/yue/ja/ko）语言段间不加空格，其余空格连接
/// （dsh `texts.filter(Boolean).join(' ')` 的按语言细化，见方案 §5-P3）。
fn join_segments(texts: &[String], language: &str) -> String {
    if matches!(language, "zh" | "yue" | "ja" | "ko") {
        texts.concat()
    } else {
        texts.join(" ")
    }
}

/// warm 会话：锁定一种语言的 recognizer + 可复用 VAD。
struct SenseVoiceSession {
    /// 构建时锁定的语言（`"auto"` 或支持集之一）；请求语言变化时由上层失效重建。
    language: String,
    /// SenseVoice 语言为模型配置级参数（无 per-stream 覆盖），须随会话锁定。
    recognizer: OfflineRecognizer,
    /// VAD 内部有流式状态：每请求 `reset` 后逐窗喂入，`Mutex` 串行化并发请求。
    vad: Mutex<VoiceActivityDetector>,
}

impl SenseVoiceSession {
    /// 提取全部语音段并逐段识别。
    fn segment_texts(&self, samples: &[f32]) -> Vec<String> {
        let vad = self
            .vad
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        vad.reset();
        let mut texts = Vec::new();
        for chunk in samples.chunks(VAD_WINDOW_SIZE) {
            vad.accept_waveform(chunk);
            drain(&self.recognizer, &vad, &mut texts);
        }
        vad.flush();
        drain(&self.recognizer, &vad, &mut texts);
        texts
    }
}

/// 取走 VAD 当前队列中的全部语音段并逐段识别（空结果段丢弃）。
fn drain(recognizer: &OfflineRecognizer, vad: &VoiceActivityDetector, texts: &mut Vec<String>) {
    while let Some(segment) = vad.front() {
        let stream = recognizer.create_stream();
        stream.accept_waveform(audio::SAMPLE_RATE as i32, segment.samples());
        recognizer.decode(&stream);
        if let Some(result) = stream.get_result() {
            let text = result.text.trim();
            if !text.is_empty() {
                texts.push(text.to_owned());
            }
        }
        vad.pop();
    }
}

/// 本地 SenseVoiceSmall 转写器（sherpa-onnx INT8）。
///
/// 持有 recognizer + VAD warm 缓存：首次转写构建会话（模型加载数百 ms 级）后
/// 跨请求复用。SenseVoice 语言为会话级配置：请求语言与缓存会话不一致时自动
/// 失效重建。模型删除/覆盖后由上层调用 [`Self::invalidate`] 失效缓存。
#[derive(Clone)]
pub struct LocalSenseVoice {
    /// 模型安装目录（含 model.int8.onnx / tokens.txt / silero_vad.onnx）。
    model_dir: PathBuf,
    /// 目录条目（kind 与文件名锁定；文件序 = 权重、词表、VAD）。
    entry: &'static LocalModelEntry,
    /// 会话 warm 缓存（构建失败不缓存，下次重试）。
    session: Arc<WarmCache<SenseVoiceSession>>,
}

impl std::fmt::Debug for LocalSenseVoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSenseVoice")
            .field("model_dir", &self.model_dir)
            .field("model_id", &self.entry.id)
            .finish_non_exhaustive()
    }
}

impl LocalSenseVoice {
    /// 按模型 id（内置目录）构造；id 不属于 SenseVoice 条目时返回 [`SttError::UnknownModel`]。
    pub fn new(model_dir: ModelDir, model_id: &str) -> Result<Self, SttError> {
        let entry: &'static LocalModelEntry =
            catalog::find(model_id).ok_or_else(|| SttError::UnknownModel(model_id.to_owned()))?;
        // 防御：目录扩展后若出现非 SenseVoice 条目，由对应适配器处理。
        if entry.kind != LocalModelKind::SenseVoice {
            return Err(SttError::UnknownModel(model_id.to_owned()));
        }
        Ok(Self {
            model_dir: model_dir.path().to_path_buf(),
            entry,
            session: Arc::new(WarmCache::new()),
        })
    }

    /// 同步转写（阻塞）。异步调用方应经 [`Transcriber::transcribe`] 走 `spawn_blocking`。
    pub fn transcribe_blocking(
        &self,
        audio_input: &TranscribeAudio,
        options: &TranscribeOptions,
    ) -> Result<String, SttError> {
        let decoded: DecodedWav = audio::decode_wav(&audio_input.wav_bytes)?;
        let mono = audio::mixdown_mono(&decoded.samples, decoded.channels);
        let samples = audio::resample_mono(&mono, decoded.sample_rate);
        // design §4.2：音频过短属于无效输入（0.25s 下限）。
        if samples.len() < audio::SAMPLE_RATE as usize / 4 {
            return Err(SttError::InvalidAudio("audio shorter than 0.25s".to_owned()));
        }
        // SenseVoice 条目文件序固定：[0] 权重、[1] 词表、[2] Silero VAD（catalog.rs）。
        let model_path = self.model_dir.join(self.entry.files[0].file);
        let tokens_path = self.model_dir.join(self.entry.files[1].file);
        let vad_path = self.model_dir.join(self.entry.files[2].file);
        // 全部文件就绪才进入推理（缺任一文件视为模型未安装）。
        for path in [&model_path, &tokens_path, &vad_path] {
            if !path.is_file() {
                return Err(SttError::ModelNotReady(format!(
                    "local model file missing: {}",
                    path.display()
                )));
            }
        }

        let language = map_language(options.language.as_deref());
        let session = self.session_for(&language, &model_path, &tokens_path, &vad_path)?;
        let texts = session.segment_texts(&samples);
        let text = join_segments(&texts, &session.language);
        // 无语音段（纯静音）→ 无效音频（防误报成功）。
        if text.is_empty() {
            return Err(SttError::InvalidAudio("no speech detected".to_owned()));
        }
        Ok(text)
    }

    /// 取语言匹配的 warm 会话；请求语言变化时失效重建（language 为模型配置级参数）。
    fn session_for(
        &self,
        language: &str,
        model_path: &Path,
        tokens_path: &Path,
        vad_path: &Path,
    ) -> Result<Arc<SenseVoiceSession>, SttError> {
        if let Some(cached) = self.session.cached() {
            if cached.language == language {
                return Ok(cached);
            }
            self.session.invalidate();
        }
        let model_path_str = path_str(model_path)?;
        let tokens_path_str = path_str(tokens_path)?;
        let vad_path_str = path_str(vad_path)?;
        let language = language.to_owned();
        self.session.get_or_init(move || {
            build_session(&model_path_str, &tokens_path_str, &vad_path_str, &language)
        })
    }

    /// 失效 warm 缓存（空缓存时为空操作）。模型文件被删除/覆盖后由上层调用，
    /// 下次转写将重新构建会话。
    pub fn invalidate(&self) {
        self.session.invalidate();
    }
}

/// 构建推理会话：`OfflineRecognizer`（SenseVoice INT8 + ITN）+ Silero VAD。
/// 创建失败（`None`）映射为 [`SttError::ModelNotReady`]。
fn build_session(
    model_path: &str,
    tokens_path: &str,
    vad_path: &str,
    language: &str,
) -> Result<Arc<SenseVoiceSession>, SttError> {
    let mut config = OfflineRecognizerConfig::default();
    config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
        model: Some(model_path.to_owned()),
        language: Some(language.to_owned()),
        use_itn: true,
    };
    config.model_config.tokens = Some(tokens_path.to_owned());
    config.model_config.num_threads = 2;
    config.model_config.provider = Some("cpu".to_owned());
    config.model_config.debug = false;
    let recognizer = OfflineRecognizer::create(&config).ok_or_else(|| {
        SttError::ModelNotReady(format!("failed to load sensevoice model: {model_path}"))
    })?;

    let silero_vad = SileroVadModelConfig {
        model: Some(vad_path.to_owned()),
        threshold: VAD_THRESHOLD,
        min_silence_duration: MIN_SILENCE_SECONDS,
        min_speech_duration: MIN_SPEECH_SECONDS,
        window_size: VAD_WINDOW_SIZE as i32,
        max_speech_duration: MAX_SPEECH_SECONDS,
    };
    let vad_config = VadModelConfig {
        silero_vad,
        ten_vad: Default::default(),
        sample_rate: audio::SAMPLE_RATE as i32,
        num_threads: 1,
        provider: Some("cpu".to_owned()),
        debug: false,
    };
    // 结果缓冲覆盖单段上限 + 切分间隔 + 余量（对齐 dsh segmentSeconds + minSilenceSeconds + 1）。
    let vad = VoiceActivityDetector::create(
        &vad_config,
        MAX_SPEECH_SECONDS + MIN_SILENCE_SECONDS + 1.0,
    )
    .ok_or_else(|| SttError::ModelNotReady(format!("failed to create silero vad: {vad_path}")))?;

    Ok(Arc::new(SenseVoiceSession {
        language: language.to_owned(),
        recognizer,
        vad: Mutex::new(vad),
    }))
}

/// 模型路径 → UTF-8 字符串（sherpa-onnx 接口要求）。
fn path_str(path: &Path) -> Result<String, SttError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| SttError::ModelNotReady("local model path is not valid UTF-8".to_owned()))
}

impl Transcriber for LocalSenseVoice {
    async fn transcribe(
        &self,
        audio: &TranscribeAudio,
        options: &TranscribeOptions,
    ) -> Result<String, SttError> {
        let audio = audio.clone();
        let options = options.clone();
        // clone 共享 warm 缓存（Arc），跨请求复用已构建的会话。
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.transcribe_blocking(&audio, &options))
            .await
            .map_err(|e| SttError::Upstream(format!("sensevoice blocking task failed: {e}")))?
    }
}

#[cfg(test)]
#[path = "sense_voice_tests.rs"]
mod tests;
