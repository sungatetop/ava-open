//! STT（语音输入）设置存储与转写服务（design docs/ava-audio/design/ava-stt-design.md §5.1）。
//!
//! 设置持久化到用户分区的 `stt-settings.json`（`<data_dir>/users/<uid>/`；匿名/
//! 公共分区即数据根目录；对齐 `computer-use-settings.json` 模式，强类型 serde，
//! 缺省回退默认值）。密钥不落本文件：供应商 API Key 一律取 `secrets.json`
//! （key=`provider:{name}`）。本地模型目录为 `<root>/stt/models`（全局，不分区）。
//!
//! [`SttService`] 聚合：设置存储 + 本地模型存储 + 供应商解析（base_url/密钥），
//! 按 `mode` 分派整段转写（local → SenseVoice 适配器 warm 缓存；provider 云端
//! 适配器按协议分派）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ava_harness::transcript::UserPartition;

use crate::app_settings::{partition_read_path, write_partition_file};
use crate::providers::store::ProviderStore;
use crate::seat::SeatSlot;
use crate::secrets::SecretStore;
use ava_audio::stt::model_store::ModelStore;
use ava_audio::stt::sense_voice::LocalSenseVoice;
use ava_audio::stt::transcribe::Transcriber;
use ava_audio::stt::{audio, catalog, dash_chat::DashChat, transcriptions, SttError};

/// 转写模式：供应商接口 / 本地模型（SenseVoice）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttMode {
    #[default]
    Provider,
    Local,
}

/// 能力档位：整段转写（听写）/ 实时对话。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttCapability {
    #[default]
    Transcribe,
    Realtime,
}

/// 云端适配器协议：auto 按供应商名映射（dashscope → DashChat，其余 → Transcriptions）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttProtocol {
    #[default]
    Auto,
    Transcriptions,
    DashChat,
}

impl SttProtocol {
    /// 按供应商名解析实际适配器协议（`auto` 的映射规则）。
    pub fn resolve(self, provider: &str) -> Self {
        match self {
            Self::Auto if provider.eq_ignore_ascii_case("dashscope") => Self::DashChat,
            Self::Auto => Self::Transcriptions,
            explicit => explicit,
        }
    }
}

/// 实时通道适配器协议：auto 按供应商名映射
/// （dashscope → DashScope 原生 inference，其余 → OpenAI 风格 realtime）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttRealtimeProtocol {
    #[default]
    Auto,
    OpenaiRealtime,
    DashInference,
}

impl SttRealtimeProtocol {
    /// 按供应商名解析实际实时协议（`auto` 的映射规则）。
    pub fn resolve(self, provider: &str) -> Self {
        match self {
            Self::Auto if provider.eq_ignore_ascii_case("dashscope") => Self::DashInference,
            Self::Auto => Self::OpenaiRealtime,
            explicit => explicit,
        }
    }
}

/// 本地转写配置（见 `catalog::LocalModelKind`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SttLocalConfig {
    /// 内置模型目录 id（`catalog::find` 可查），如 `sensevoice-small`。
    #[serde(default = "default_local_model")]
    pub model_id: String,
    /// 语言（BCP-47 或 `auto` 自动检测）。
    #[serde(default = "default_auto")]
    pub language: String,
}

/// 供应商转写配置（密钥不落盘，取 `secrets.json` 的 `provider:{name}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SttProviderConfig {
    /// 供应商名（providers 注册表中的 key）。
    #[serde(default = "default_provider_name")]
    pub provider: String,
    /// 适配器协议（`auto` 按供应商名映射）。
    #[serde(default)]
    pub protocol: SttProtocol,
    /// 转写模型名（如 `qwen3-asr-flash`）。
    #[serde(default = "default_provider_model")]
    pub model: String,
    /// 语言（BCP-47 或 `auto`）。
    #[serde(default = "default_auto")]
    pub language: String,
    /// 热词 / 上下文偏置（可选）。
    #[serde(default)]
    pub hotwords: String,
}

/// 实时对话配置（密钥不落盘，取 `secrets.json` 的 `provider:{name}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SttRealtimeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_provider_name")]
    pub provider: String,
    /// 实时通道协议（`auto` 按供应商名映射）。
    #[serde(default)]
    pub protocol: SttRealtimeProtocol,
    #[serde(default = "default_realtime_model")]
    pub model: String,
}

/// 落盘配置结构（缺省字段回退默认值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SttSettingsFile {
    /// 模块总开关：仅前端能力门控，不限制服务端端点可用性。
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub mode: SttMode,
    #[serde(default)]
    pub capability: SttCapability,
    #[serde(default = "default_local")]
    pub local: SttLocalConfig,
    #[serde(default = "default_provider")]
    pub provider: SttProviderConfig,
    #[serde(default = "default_realtime")]
    pub realtime: SttRealtimeConfig,
}

impl Default for SttSettingsFile {
    fn default() -> Self {
        serde_json::from_value(Value::Object(Default::default()))
            .unwrap_or_else(|_| Self::builtin_default())
    }
}

impl SttSettingsFile {
    /// 内置默认值（serde 缺省字段合成）。
    fn builtin_default() -> Self {
        Self {
            enabled: false,
            mode: SttMode::Provider,
            capability: SttCapability::Transcribe,
            local: default_local(),
            provider: default_provider(),
            realtime: default_realtime(),
        }
    }
}

fn default_local_model() -> String {
    "sensevoice-small".to_string()
}

fn default_provider_name() -> String {
    "dashscope".to_string()
}

fn default_provider_model() -> String {
    "qwen3-asr-flash".to_string()
}

fn default_realtime_model() -> String {
    "qwen3-asr-flash-realtime".to_string()
}

fn default_auto() -> String {
    "auto".to_string()
}

fn default_local() -> SttLocalConfig {
    SttLocalConfig {
        model_id: default_local_model(),
        language: default_auto(),
    }
}

fn default_provider() -> SttProviderConfig {
    SttProviderConfig {
        provider: default_provider_name(),
        protocol: SttProtocol::Auto,
        model: default_provider_model(),
        language: default_auto(),
        hotwords: String::new(),
    }
}

fn default_realtime() -> SttRealtimeConfig {
    SttRealtimeConfig {
        enabled: false,
        provider: default_provider_name(),
        protocol: SttRealtimeProtocol::Auto,
        model: default_realtime_model(),
    }
}

/// patch 校验：枚举字段合法性 + local.model_id 必须在内置目录中。
fn validate_patch(patch: &Value) -> Result<(), String> {
    if let Some(mode) = patch.get("mode") {
        let s = mode.as_str().ok_or("mode 必须为字符串")?;
        if serde_json::from_value::<SttMode>(mode.clone()).is_err() {
            return Err(format!("mode 须为 provider|local 之一: {s}"));
        }
    }
    if let Some(cap) = patch.get("capability") {
        if serde_json::from_value::<SttCapability>(cap.clone()).is_err() {
            return Err("capability 须为 transcribe|realtime 之一".into());
        }
    }
    if let Some(local) = patch.get("local") {
        let obj = local.as_object().ok_or("local 必须为对象")?;
        if let Some(id) = obj.get("model_id") {
            let s = id.as_str().ok_or("local.model_id 必须为字符串")?;
            if catalog::find(s).is_none() {
                return Err(format!("local.model_id 不在内置模型目录中: {s}"));
            }
        }
    }
    if let Some(provider) = patch.get("provider") {
        let obj = provider.as_object().ok_or("provider 必须为对象")?;
        if let Some(p) = obj.get("protocol") {
            if serde_json::from_value::<SttProtocol>(p.clone()).is_err() {
                return Err("provider.protocol 须为 auto|transcriptions|dash_chat 之一".into());
            }
        }
    }
    if let Some(realtime) = patch.get("realtime") {
        let obj = realtime.as_object().ok_or("realtime 必须为对象")?;
        if let Some(p) = obj.get("protocol") {
            if serde_json::from_value::<SttRealtimeProtocol>(p.clone()).is_err() {
                return Err(
                    "realtime.protocol 须为 auto|openai_realtime|dash_inference 之一".into(),
                );
            }
        }
    }
    Ok(())
}

/// 将 patch 的字段合并进 base（仅覆盖已存在的键，对齐 app-settings `merge_patch`）。
fn merge_patch(base: &mut Value, patch: &Value) {
    if let (Value::Object(b), Value::Object(p)) = (base, patch) {
        for (k, v) in p {
            if b.contains_key(k) {
                b.insert(k.clone(), v.clone());
            }
        }
    }
}

/// 分区设置缓存：uid → 设置状态（`Arc` 使克隆共享同一缓存）。
type SettingsCache = Arc<RwLock<HashMap<Option<Arc<str>>, Arc<Mutex<SttSettingsFile>>>>>;

/// STT 设置存储句柄（按用户分区键控；线程安全缓存 + 落盘）。
///
/// 构造期不读盘；分区设置在首次访问时惰性加载。无分区参数的旧方法为过渡
/// 包装（P4.3 起按座位分区，未登录回退公共根），P6 删。
#[derive(Clone)]
pub struct SttSettings {
    /// 全局数据根（公共根语义）：过渡包装与 legacy 只读回退据此解析路径。
    data_dir: PathBuf,
    /// 座位槽（过渡包装的分区来源；未登录回退公共根）。
    seat: Arc<SeatSlot>,
    /// 分区 uid → 设置状态（`None` = 匿名公共根）。
    cache: SettingsCache,
}

impl SttSettings {
    /// 构造存储（不读盘：分区设置在首次访问时惰性加载）。
    pub fn new(data_dir: &std::path::Path, seat: Arc<SeatSlot>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            seat,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// 过渡包装（P6 删）：当前座位分区（未登录回退公共根）。
    fn partition(&self) -> UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 取分区设置状态（惰性加载：用户分区文件缺失时回退公共根遗留文件）。
    fn state_in(&self, partition: &UserPartition) -> Arc<Mutex<SttSettingsFile>> {
        let key: Option<Arc<str>> = partition.uid().map(Arc::from);
        let cached = self
            .cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .map(Arc::clone);
        if let Some(state) = cached {
            return state;
        }
        // 读锁须在取写锁前释放，否则同一线程读后写会死锁。
        let mut cache = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = partition_read_path(&self.data_dir, partition, UserPartition::stt_settings_file);
        Arc::clone(
            cache
                .entry(key)
                .or_insert_with(|| Arc::new(Mutex::new(load(&path)))),
        )
    }

    /// 指定分区的当前设置快照。
    pub fn get_in(&self, partition: &UserPartition) -> SttSettingsFile {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::get_in`]。
    pub fn get(&self) -> SttSettingsFile {
        self.get_in(&self.partition())
    }

    /// patch 更新（校验 + 合并 + 落盘到分区自身文件），返回更新后的完整设置
    /// （camelCase 输出对齐前端）。
    pub fn update_in(
        &self,
        partition: &UserPartition,
        patch: &Value,
    ) -> Result<SttSettingsFile, String> {
        validate_patch(patch)?;
        let state = self.state_in(partition);
        let mut guard = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut current = serde_json::to_value(&*guard).map_err(|e| e.to_string())?;
        merge_patch(&mut current, patch);
        let updated: SttSettingsFile =
            serde_json::from_value(current).map_err(|e| format!("settings patch 无效: {e}"))?;
        let json = serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
        write_partition_file(&partition.stt_settings_file(), &json)?;
        *guard = updated.clone();
        Ok(updated)
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::update_in`]。
    pub fn update(&self, patch: &Value) -> Result<SttSettingsFile, String> {
        self.update_in(&self.partition(), patch)
    }
}

/// 读取落盘设置（文件不存在或解析失败时回退默认值）。
fn load(path: &std::path::Path) -> SttSettingsFile {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(SttSettingsFile::builtin_default)
}

/// warm 本地转写实例：缓存最近使用的模型适配器，模型上下文/会话加载（数百 ms 级）
/// 跨请求复用；模型切换时重建，删除/重新下载时由端点层调用
/// [`SttService::invalidate_warm_local`] 失效。
struct WarmLocal {
    model_id: String,
    transcriber: AnyLocalTranscriber,
}

/// 本地转写适配器统一句柄。`Transcriber` 为 RPITIT trait（不可 dyn），用枚举
/// 委托统一类型（对齐 [`AnyRealtimeSession`]）；当前仅 SenseVoice 一种实现，
/// 保留枚举形态以便目录扩展新增本地模型种类时平滑扩臂。
#[derive(Clone, Debug)]
enum AnyLocalTranscriber {
    SenseVoice(LocalSenseVoice),
}

impl AnyLocalTranscriber {
    async fn transcribe(
        &self,
        audio: &ava_audio::stt::TranscribeAudio,
        options: &ava_audio::stt::TranscribeOptions,
    ) -> Result<String, SttError> {
        match self {
            Self::SenseVoice(t) => Transcriber::transcribe(t, audio, options).await,
        }
    }
}

/// STT 服务：设置 + 本地模型存储 + 供应商解析，按 mode 分派整段转写。
pub struct SttService {
    settings: SttSettings,
    models: Arc<ModelStore>,
    /// 本地模型目录（`<data_dir>/stt/models`，与 [`Self::models`] 同源）。
    models_dir: PathBuf,
    secrets: Arc<Mutex<SecretStore>>,
    providers: Arc<Mutex<ProviderStore>>,
    /// warm 本地转写实例（至多缓存最近使用的一个模型）。
    warm_local: Mutex<Option<WarmLocal>>,
}

impl SttService {
    /// 装配：模型目录固定 `<data_dir>/stt/models`。
    pub fn new(
        data_dir: &std::path::Path,
        seat: Arc<SeatSlot>,
        secrets: Arc<Mutex<SecretStore>>,
        providers: Arc<Mutex<ProviderStore>>,
    ) -> Result<Self, SttError> {
        Ok(Self {
            settings: SttSettings::new(data_dir, seat),
            models: Arc::new(ModelStore::new(data_dir.join("stt").join("models"))?),
            models_dir: data_dir.join("stt").join("models"),
            secrets,
            providers,
            warm_local: Mutex::new(None),
        })
    }

    /// 设置存储句柄（端点读改用）。
    pub fn settings(&self) -> &SttSettings {
        &self.settings
    }

    /// 本地模型存储句柄（模型管理端点用）。
    pub fn models(&self) -> &ModelStore {
        &self.models
    }

    /// 本地模型存储 Arc（后台下载任务跨 await 持有用）。
    pub fn models_for_download(&self) -> Arc<ModelStore> {
        Arc::clone(&self.models)
    }

    /// 取本地转写实例（warm 缓存）：按模型条目的 `kind` 分派适配器，
    /// 命中缓存直接复用（模型切换时重建）。
    fn local_transcriber(&self, model_id: &str) -> Result<AnyLocalTranscriber, SttError> {
        let entry =
            catalog::find(model_id).ok_or_else(|| SttError::UnknownModel(model_id.to_owned()))?;
        // 全程同步（适配器 new 不加载模型，上下文/会话惰性构建）：无 await 点，可持锁。
        let mut warm = self
            .warm_local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = warm.as_ref() {
            if cached.model_id == model_id {
                return Ok(cached.transcriber.clone());
            }
        }
        let dir = ava_audio::stt::ModelDir(self.models_dir.clone());
        let transcriber = match entry.kind {
            catalog::LocalModelKind::SenseVoice => {
                AnyLocalTranscriber::SenseVoice(LocalSenseVoice::new(dir, model_id)?)
            }
        };
        *warm = Some(WarmLocal {
            model_id: model_id.to_owned(),
            transcriber: transcriber.clone(),
        });
        Ok(transcriber)
    }

    /// 失效 warm 本地实例（模型删除/重新下载时由端点层调用）；id 不匹配时保持不动。
    pub fn invalidate_warm_local(&self, model_id: &str) {
        let mut warm = self
            .warm_local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if warm
            .as_ref()
            .is_some_and(|cached| cached.model_id == model_id)
        {
            *warm = None;
        }
    }

    /// 整段转写：WAV 原始字节 → 文本。`language` 来自 query 覆盖（"auto" 视为未指定）。
    ///
    /// 按 `mode` 分派：local → SenseVoice（模型须已安装）；
    /// provider → 适配器（协议按 settings.provider.protocol，auto 按供应商名映射）。
    pub async fn transcribe_in(
        &self,
        partition: &UserPartition,
        wav_bytes: Vec<u8>,
        language_override: Option<&str>,
    ) -> Result<String, SttError> {
        let normalized = audio::normalize_wav(&wav_bytes)?;
        let audio = ava_audio::stt::TranscribeAudio {
            wav_bytes: normalized,
        };
        let settings = self.settings.get_in(partition);
        match settings.mode {
            SttMode::Local => {
                let language = language_override.or(Some(settings.local.language.as_str()));
                let options = ava_audio::stt::TranscribeOptions {
                    language: non_auto(language),
                    prompt: None,
                };
                let transcriber = self.local_transcriber(&settings.local.model_id)?;
                transcriber.transcribe(&audio, &options).await
            }
            SttMode::Provider => {
                let cfg = settings.provider;
                let (base_url, api_key) = self.provider_conn(partition, &cfg.provider)?;
                let language = language_override.or(Some(cfg.language.as_str()));
                let options = ava_audio::stt::TranscribeOptions {
                    language: non_auto(language),
                    prompt: non_empty(Some(cfg.hotwords.as_str())),
                };
                match cfg.protocol.resolve(&cfg.provider) {
                    SttProtocol::DashChat => {
                        let chat = DashChat::new(&base_url, api_key, cfg.model)?;
                        Transcriber::transcribe(&chat, &audio, &options).await
                    }
                    SttProtocol::Transcriptions | SttProtocol::Auto => {
                        let api =
                            transcriptions::Transcriptions::new(&base_url, api_key, cfg.model)?;
                        Transcriber::transcribe(&api, &audio, &options).await
                    }
                }
            }
        }
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::transcribe_in`]。
    pub async fn transcribe(
        &self,
        wav_bytes: Vec<u8>,
        language_override: Option<&str>,
    ) -> Result<String, SttError> {
        self.transcribe_in(&self.settings.partition(), wav_bytes, language_override)
            .await
    }

    /// 实时会话连接参数 `(base_url, api_key, model, protocol)`——WS 桥用
    /// （design §5.2：密钥不出边车）。protocol 已按供应商解析（`auto` 落到具体适配器）。
    /// 未启用实时对话 / 供应商或密钥缺失返回 [`SttError::Auth`]。
    pub fn realtime_conn_in(
        &self,
        partition: &UserPartition,
    ) -> Result<(String, String, String, SttRealtimeProtocol), SttError> {
        let settings = self.settings.get_in(partition);
        let cfg = &settings.realtime;
        if !cfg.enabled {
            return Err(SttError::Auth("实时对话未启用（设置 → 语音输入）".into()));
        }
        let (base_url, api_key) = self.provider_conn(partition, &cfg.provider)?;
        Ok((
            base_url,
            api_key,
            cfg.model.clone(),
            cfg.protocol.resolve(&cfg.provider),
        ))
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::realtime_conn_in`]。
    pub fn realtime_conn(&self) -> Result<(String, String, String, SttRealtimeProtocol), SttError> {
        self.realtime_conn_in(&self.settings.partition())
    }

    /// 建立实时上游会话（WS 桥用）：按 realtime 配置 + secrets 分派适配器。
    /// `RealtimeSession` 为 RPITIT trait（不可 dyn），用 [`AnyRealtimeSession`] 统一。
    pub async fn realtime_start_in(
        &self,
        partition: &UserPartition,
    ) -> Result<AnyRealtimeSession, SttError> {
        use ava_audio::stt::realtime::{RealtimeOptions, RealtimeTranscriber};
        let (base_url, api_key, model, protocol) = self.realtime_conn_in(partition)?;
        match protocol {
            SttRealtimeProtocol::DashInference => {
                let stream =
                    ava_audio::stt::dash_stream::DashStreamRealtime::new(&base_url, api_key)?;
                stream
                    .start(&RealtimeOptions {
                        model,
                        language: None,
                    })
                    .await
                    .map(AnyRealtimeSession::DashInference)
            }
            SttRealtimeProtocol::OpenaiRealtime | SttRealtimeProtocol::Auto => {
                let realtime =
                    ava_audio::stt::realtime::DashRealtime::new(&base_url, api_key, &model)?;
                realtime
                    .start(&RealtimeOptions {
                        model,
                        language: None,
                    })
                    .await
                    .map(AnyRealtimeSession::OpenaiRealtime)
            }
        }
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::realtime_start_in`]。
    pub async fn realtime_start(&self) -> Result<AnyRealtimeSession, SttError> {
        self.realtime_start_in(&self.settings.partition()).await
    }

    /// 解析供应商连接：base_url 取 providers 注册表，API Key 取 secrets.json。
    /// 配置缺失（未知供应商 / 未配 Key）返回 [`SttError::Auth`]（调用方映射 400）。
    fn provider_conn(
        &self,
        partition: &UserPartition,
        name: &str,
    ) -> Result<(String, String), SttError> {
        let base_url = self
            .providers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(partition, name)
            .map(|p| p.base_url)
            .ok_or_else(|| SttError::Auth(format!("供应商未配置: {name}")))?;
        let api_key = self
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(partition, &format!("provider:{name}"))
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| {
                SttError::Auth(format!("供应商 {name} 未配置 API Key（请在设置页补充）"))
            })?;
        Ok((base_url, api_key))
    }
}

/// 实时会话统一句柄：按供应商解析出的协议分派到具体适配器。
/// `RealtimeSession` 为 RPITIT trait（不可 dyn），用枚举委托统一会话类型。
pub enum AnyRealtimeSession {
    OpenaiRealtime(ava_audio::stt::realtime::DashRealtimeSession),
    DashInference(ava_audio::stt::dash_stream::DashStreamSession),
}

impl ava_audio::stt::realtime::RealtimeSession for AnyRealtimeSession {
    async fn push_audio(&mut self, pcm: Vec<u8>) -> Result<(), SttError> {
        match self {
            Self::OpenaiRealtime(s) => s.push_audio(pcm).await,
            Self::DashInference(s) => s.push_audio(pcm).await,
        }
    }

    async fn commit(&mut self) -> Result<(), SttError> {
        match self {
            Self::OpenaiRealtime(s) => s.commit().await,
            Self::DashInference(s) => s.commit().await,
        }
    }

    async fn finish(&mut self) -> Result<String, SttError> {
        match self {
            Self::OpenaiRealtime(s) => s.finish().await,
            Self::DashInference(s) => s.finish().await,
        }
    }

    fn poll_event(&mut self) -> Option<ava_audio::stt::realtime::RealtimeEvent> {
        match self {
            Self::OpenaiRealtime(s) => s.poll_event(),
            Self::DashInference(s) => s.poll_event(),
        }
    }
}

/// "auto" / 空串 → None（自动检测）。
fn non_auto(language: Option<&str>) -> Option<String> {
    non_empty(language)
}

/// 过滤空串。
fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(str::to_string)
}

#[cfg(test)]
#[path = "stt_tests.rs"]
mod tests;
