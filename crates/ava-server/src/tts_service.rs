//! TTS（语音合成）服务：配置读取 / 密钥 / 引擎缓存 / 合成落盘
//!（设计文档 `ava-tts-design.md` §3.3，一期云端 DashScope CosyVoice HTTP SSE）。
//!
//! 职责边界（镜像 comfy 模式）：
//! - 连接配置读 `app-settings.json` 的 `tts` 分节（读写复用 `/v1/settings`），
//!   DashScope key 存 `secrets.json`（键 `provider:dashscope`），本服务按需构造引擎；
//! - 合成产物落 `<partition>/audio/tts/<hash>.wav`（tmp+rename 原子写），同键
//!   （text/voice/speed/model）命中缓存直接复用，不重复请求上游。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use ava_audio::tts::dash_sse::DashSseCloudTts;
use ava_audio::tts::{wav, SynthOptions, SynthesizedAudio, TtsEngine};
use ava_harness::transcript::UserPartition;

use crate::app_settings::AppSettings;
use crate::secrets::SecretStore;

/// DashScope 密钥键（secrets.json；对齐供应商密钥命名 `provider:{name}`）。
const DASHSCOPE_API_KEY: &str = "provider:dashscope";

/// DashScope 线上 base_url（HTTP SSE 线，`DashSseCloudTts` 指到域名根）。
const DASHSCOPE_BASE_URL: &str = "https://dashscope.aliyuncs.com";

/// 配置缺省值（与 `default_tts()` 一致；分节字段缺失/空白时回退）。
const DEFAULT_MODEL: &str = "cosyvoice-v3-flash";
const DEFAULT_VOICE: &str = "longanyang";

/// 引擎缓存：key = 分区 uid（`None` = 公共根），value = ((model, api_key), engine)。
type EngineCache = Mutex<HashMap<Option<Arc<str>>, ((String, String), DashSseCloudTts)>>;

/// TTS 服务（配置实时读 `AppSettings` 缓存；引擎按分区 + (model, api_key) 缓存复用，
/// 避免每次合成重建 reqwest Client）。
pub struct TtsService {
    app_settings: AppSettings,
    secrets: Arc<Mutex<SecretStore>>,
    /// 引擎缓存：分区级（配置或密钥变更时重建）。
    engine: EngineCache,
}

impl TtsService {
    pub fn new(app_settings: AppSettings, secrets: Arc<Mutex<SecretStore>>) -> Self {
        Self {
            app_settings,
            secrets,
            engine: Mutex::new(HashMap::new()),
        }
    }

    /// 分区内 TTS 是否启用（设置页开关；关闭时端点报错、工具不注册）。
    pub fn enabled_in(&self, partition: &UserPartition) -> bool {
        self.section_in(partition)
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::enabled_in`]。
    pub fn enabled(&self) -> bool {
        self.enabled_in(&self.app_settings.partition())
    }

    /// 分区内 tts 分节快照。
    fn section_in(&self, partition: &UserPartition) -> Value {
        self.app_settings.tts_in(partition)
    }

    /// 分区内模型名（空白回退默认）。
    fn model_in(&self, partition: &UserPartition) -> String {
        string_field(&self.section_in(partition), "model", DEFAULT_MODEL)
    }

    /// 分区内音色（空白回退默认）。
    fn voice_in(&self, partition: &UserPartition) -> String {
        string_field(&self.section_in(partition), "voice", DEFAULT_VOICE)
    }

    /// 分区内语速倍率（越界/缺失回退 1.0；patch 校验已限 0.5–2.0，历史脏数据兜底）。
    fn speed_in(&self, partition: &UserPartition) -> f32 {
        f32_from(&self.section_in(partition), "speed")
    }

    /// 分区内 DashScope 密钥（缺失报错，引导设置页配置）。
    fn api_key_in(&self, partition: &UserPartition) -> Result<String, ava_audio::tts::TtsError> {
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(partition, DASHSCOPE_API_KEY)
            .ok_or_else(|| {
                ava_audio::tts::TtsError::Auth(
                    "DashScope 密钥未配置（密钥存储 `provider:dashscope`）".into(),
                )
            })
    }

    /// 分区内引擎（按分区 + (model, api_key) 缓存复用）。
    fn engine_in(
        &self,
        partition: &UserPartition,
    ) -> Result<DashSseCloudTts, ava_audio::tts::TtsError> {
        let model = self.model_in(partition);
        let api_key = self.api_key_in(partition)?;
        let key = partition.uid().map(Arc::from);
        let mut cache = self
            .engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(((m, k), engine)) = cache.get(&key) {
            if m == &model && k == &api_key {
                return Ok(engine.clone());
            }
        }
        let engine = DashSseCloudTts::new(DASHSCOPE_BASE_URL, api_key.clone(), model.clone())?;
        cache.insert(key, ((model, api_key), engine.clone()));
        Ok(engine)
    }

    /// 分区内整段合成（voice/speed 入参可选覆盖，缺省读该分区设置分节）。
    pub async fn synthesize_in(
        &self,
        partition: &UserPartition,
        text: &str,
        voice: Option<&str>,
        speed: Option<f32>,
    ) -> Result<SynthesizedAudio, ava_audio::tts::TtsError> {
        let opts = SynthOptions {
            voice: voice
                .map(str::to_string)
                .unwrap_or_else(|| self.voice_in(partition)),
            speed: speed.unwrap_or_else(|| self.speed_in(partition)),
        };
        self.engine_in(partition)?.synthesize(text, &opts).await
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::synthesize_in`]。
    pub async fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        speed: Option<f32>,
    ) -> Result<SynthesizedAudio, ava_audio::tts::TtsError> {
        self.synthesize_in(&self.app_settings.partition(), text, voice, speed)
            .await
    }

    /// 分区内合成并落盘（`<hash>.wav`，同键命中直接复用）。返回工具/HTTP 面结果 JSON：
    /// `{path, sample_rate, duration_sec, bytes, cached}`。
    pub async fn speak_to_file_in(
        &self,
        partition: &UserPartition,
        text: &str,
        voice: Option<&str>,
    ) -> Result<Value, ava_audio::tts::TtsError> {
        let root = partition.tts_audio();
        let model = self.model_in(partition);
        let resolved_voice = voice
            .map(str::to_string)
            .unwrap_or_else(|| self.voice_in(partition));
        let speed = self.speed_in(partition);
        let path = root.join(format!(
            "{}.wav",
            cache_key(text, &resolved_voice, speed, &model)
        ));
        if let Some(value) = load_cached(&path) {
            return Ok(value);
        }
        let audio = self
            .engine_in(partition)?
            .synthesize(
                text,
                &SynthOptions {
                    voice: resolved_voice,
                    speed,
                },
            )
            .await?;
        std::fs::create_dir_all(&root)?;
        // tmp + rename 原子写（对齐 comfy 启用表先例），避免并发半写产物被复用。
        let tmp = path.with_extension("wav.tmp");
        std::fs::write(&tmp, &audio.wav_bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(speak_result(
            &path,
            &audio.wav_bytes,
            audio.sample_rate,
            false,
        ))
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::speak_to_file_in`]。
    pub async fn speak_to_file(
        &self,
        text: &str,
        voice: Option<&str>,
    ) -> Result<Value, ava_audio::tts::TtsError> {
        self.speak_to_file_in(&self.app_settings.partition(), text, voice)
            .await
    }

    /// 分区内读取音频产物字节（供 `GET /v1/tts/audio`）：仅允许落在
    /// `<partition>/audio/tts` 缓存目录内的路径，越界/不存在返回 `None`。
    pub fn read_audio_in(&self, partition: &UserPartition, requested: &str) -> Option<Vec<u8>> {
        let root = partition.tts_audio().canonicalize().ok()?;
        let file = Path::new(requested).canonicalize().ok()?;
        if !file.starts_with(&root) || !file.is_file() {
            return None;
        }
        std::fs::read(&file).ok()
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::read_audio_in`]。
    pub fn read_audio(&self, requested: &str) -> Option<Vec<u8>> {
        self.read_audio_in(&self.app_settings.partition(), requested)
    }
}

/// 分节字符串字段（缺失/非字符串/空白回退默认值）。
fn string_field(section: &Value, key: &str, default: &str) -> String {
    section
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

/// 分节数值字段（缺失/越界回退 1.0；合法值域 0.5–2.0）。
fn f32_from(section: &Value, key: &str) -> f32 {
    section
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| (0.5..=2.0).contains(v))
        .unwrap_or(1.0) as f32
}

/// 缓存键：sha256(text ‖ voice ‖ speed ‖ model)（任一影响输出的因子变化即失效）。
pub(crate) fn cache_key(text: &str, voice: &str, speed: f32, model: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text);
    for part in [voice, format!("{speed:.2}").as_str(), model] {
        hasher.update([0]);
        hasher.update(part);
    }
    format!("{:x}", hasher.finalize())
}

/// 读取缓存产物（缺失/损坏返回 `None` 走重合成）。
fn load_cached(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    let meta = wav::parse_header(&bytes).ok()?;
    Some(speak_result(path, &bytes, meta.sample_rate, true))
}

/// 合成结果 → JSON（duration 按标准 44 字节 PCM 头后的数据长度估算）。
fn speak_result(path: &Path, bytes: &[u8], sample_rate: u32, cached: bool) -> Value {
    let data_bytes = bytes.len().saturating_sub(44);
    // DashScope CosyVoice 输出固定 24kHz 单声道 16bit；头信息解析失败时回退。
    let byte_rate = f64::from(sample_rate) * 2.0;
    let duration = if byte_rate > 0.0 {
        data_bytes as f64 / byte_rate
    } else {
        0.0
    };
    json!({
        "path": path.display().to_string(),
        "sample_rate": sample_rate,
        "duration_sec": (duration * 100.0).round() / 100.0,
        "bytes": bytes.len(),
        "cached": cached,
    })
}

#[cfg(test)]
#[path = "tts_service_tests.rs"]
mod tests;
