//! 通用客户端设置存储（权限与安全 / 开发环境）。
//!
//! 持久化到用户分区的 `app-settings.json`（`<data_dir>/users/<uid>/`；匿名/公共
//! 分区即数据根目录），记录各分节 JSON。前端设置页经 `/v1/settings` 端点读写，
//! 替代原先的 localStorage 本地偏好。P3.5 起按 [`UserPartition`] 键控：无分区
//! 参数的旧方法为过渡包装（P4.3 起按[`SeatSlot`]“座位”分区，未登录回退公共根），
//! P6 删。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use ava_harness::transcript::UserPartition;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::seat::SeatSlot;
use crate::secrets::SecretStore;

/// 默认权限与安全配置。
fn default_permission() -> Value {
    json!({
        "require_command_approval": true,
        "require_file_approval": true,
        "require_directory_approval": true,
        "enable_audit_log": true,
        "default_mode": "auto",
        // AI 审核（Auto 档 Critical 调用先经 LLM 三态裁决）：
        // `model` 为 null 时跟随会话默认模型。
        "reviewer": {
            "enabled": true,
            "model": null,
            "timeout_ms": 30000,
            "intent_messages": 6,
            "intent_tool_calls": 8,
            "intent_max_bytes": 6144
        }
    })
}

/// 默认开发环境配置。
fn default_devenv() -> Value {
    json!({
        "node_path": "",
        "python_path": "",
        "shell": "powershell",
        "use_builtin_runtime": true
    })
}

/// 广场数字员工注册令牌的固定默认值。
///
/// **必须与 ava_square 侧 `default_agent_register_token()`
/// （`ava_square/src/models/config.rs`）保持一致**——两端同源才能开箱即通；
/// 需要轮换时两端同时用 `AVA_SQUARE_AGENT_TOKEN` 覆盖。
pub const DEFAULT_SQUARE_AGENT_TOKEN: &str = "agent-square-register-token-shared";

/// 默认广场（ava_square 注册中心）连接配置。
fn default_square() -> Value {
    json!({
        "registry_url": "http://127.0.0.1:12340",
        "enabled": false,
        "register_on_start": true,
        "instance_name": "Ava Instance",
        "instance_description": "Ava 主智能体实例，通过 A2A 提供跨实例协作",
        "instance_owner": "",
        "instance_port": 8765,
        "heartbeat_interval_sec": 5,
        "websocket_key": "agent-square-websocket-shared-32",
        "agent_token": DEFAULT_SQUARE_AGENT_TOKEN,
        "zip_password": ""
    })
}

/// 默认 skill-learning（自动学习）配置。`skill_search_enabled` 为 skill search
/// 主动发现开关（P2，默认开；env AVA_SKILL_SEARCH_ENABLE/DISABLE 可覆盖）。
fn default_skill_learning() -> Value {
    json!({
        "enabled": false,
        "backend": "heuristic",
        "skill_search_enabled": true
    })
}

/// 默认浏览器控制配置（开关即控制点：开启则 ava-daemon 随 ava-server 自动启动）。
fn default_browser() -> Value {
    json!({
        "enabled": true
    })
}

/// 默认遥测（OTLP 导出）配置。认证值存 `secrets.json`（键 `telemetry:otlp`），
/// 不落本分节。
fn default_telemetry() -> Value {
    json!({
        "enabled": false,
        "otlp_endpoint": "",
        "otlp_headers": {},
        "sample_ratio": 1.0
    })
}

/// 默认沙箱配置。网络隔离默认 `none`（沙箱内命令可正常联网）；执行模式
/// 默认 `auto`（写类命令走沙箱，纯读直通）。
fn default_sandbox() -> Value {
    json!({
        "network_mode": "none",
        "blocked_domains": [],
        "exec_mode": "auto"
    })
}

/// 默认 ComfyUI 连接配置（token 存 `secrets.json`，键 `comfy:api_token`）。
fn default_comfy() -> Value {
    json!({
        "enabled": false,
        "base_url": "http://127.0.0.1:8188"
    })
}

/// 默认 TTS（语音合成）配置（一期云端 DashScope CosyVoice；key 存
/// `secrets.json`，键 `provider:dashscope`）。
fn default_tts() -> Value {
    json!({
        "enabled": false,
        "engine": "cloud-dashscope",
        "model": "cosyvoice-v3-flash",
        "voice": "longanyang",
        "speed": 1.0
    })
}

/// 默认认证配置：注册/登录权威源（`local` = 本地账号；`square` = ava_square
/// 企业账号）。权威源切换由企业连接动作（[`AppSettings::connect_enterprise`]）
/// 自动完成，不经设置接口。
fn default_auth() -> Value {
    json!({
        "authority": "local"
    })
}

/// 默认 workspace-changes 限额（P3.2）：摘要展开文件数 / 每会话保留轮数。
fn default_changes() -> Value {
    json!({
        "max_files": 50,
        "max_records_per_session": 20
    })
}

/// 落盘配置结构（宽松 JSON，缺省回退默认值）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppSettingsFile {
    #[serde(default = "default_permission")]
    permission: Value,
    #[serde(default = "default_devenv")]
    devenv: Value,
    #[serde(default = "default_square")]
    square: Value,
    #[serde(default = "default_skill_learning")]
    skill_learning: Value,
    #[serde(default = "default_browser")]
    browser: Value,
    #[serde(default = "default_telemetry")]
    telemetry: Value,
    #[serde(default = "default_sandbox")]
    sandbox: Value,
    #[serde(default = "default_comfy")]
    comfy: Value,
    #[serde(default = "default_tts")]
    tts: Value,
    #[serde(default = "default_auth")]
    auth: Value,
    #[serde(default = "default_changes")]
    changes: Value,
}

/// 分区设置缓存：uid → 设置状态（`Arc` 使克隆共享同一缓存）。
type SettingsCache = Arc<RwLock<HashMap<Option<Arc<str>>, Arc<Mutex<AppSettingsFile>>>>>;

/// 通用客户端设置存储（去进程级化 P3.5：按用户分区键控）。
///
/// 构造期不读盘；某个分区的设置首次访问时惰性加载并缓存。无分区参数的旧
/// 方法为过渡包装（按进程级当前分区），P6 删。
#[derive(Clone)]
pub struct AppSettings {
    /// 全局数据根（公共根语义）：过渡包装与 legacy 只读回退据此解析路径。
    data_dir: PathBuf,
    /// 座位槽（过渡包装的分区来源；未登录回退公共根）。
    seat: Arc<SeatSlot>,
    /// 分区 uid → 设置状态（`None` = 匿名公共根）。
    cache: SettingsCache,
}

impl AppSettings {
    /// 构造存储（不读盘：分区设置在首次访问时惰性加载）。
    pub fn new(data_dir: &std::path::Path, seat: Arc<SeatSlot>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            seat,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// 实例级（部署级）只读视图：不绑定座位，过渡包装分区固定回退公共根。
    fn instance(data_dir: &std::path::Path) -> Self {
        Self::new(data_dir, SeatSlot::new())
    }

    /// 过渡包装（P6 删）：当前座位分区（未登录回退公共根）。
    pub fn partition(&self) -> UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 分区状态的缓存键（`None` = 匿名公共根）。
    fn cache_key(partition: &UserPartition) -> Option<Arc<str>> {
        partition.uid().map(Arc::from)
    }

    /// 取分区状态（惰性加载：用户分区文件缺失时回退公共根遗留文件）。
    fn state_in(&self, partition: &UserPartition) -> Arc<Mutex<AppSettingsFile>> {
        let key = Self::cache_key(partition);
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
        let path = partition_read_path(&self.data_dir, partition, UserPartition::app_settings_file);
        Arc::clone(
            cache
                .entry(key)
                .or_insert_with(|| Arc::new(Mutex::new(load(&path)))),
        )
    }

    /// 落盘到分区自身文件（用户分区自动建父目录；不写入公共根）。
    fn persist(partition: &UserPartition, state: &AppSettingsFile) -> Result<(), String> {
        let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
        write_partition_file(&partition.app_settings_file(), &json)
    }

    /// 全量读取（供 GET /v1/settings）。
    pub fn all_in(&self, partition: &UserPartition) -> Value {
        let state = self.state_in(partition);
        let state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        json!({
            "permission": state.permission,
            "devenv": state.devenv,
            "square": state.square,
            "skillLearning": state.skill_learning,
            "browser": state.browser,
            "telemetry": state.telemetry,
            "sandbox": state.sandbox,
            "comfy": state.comfy,
            "tts": state.tts,
            "auth": state.auth,
            "changes": state.changes,
        })
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::all_in`]。
    pub fn all(&self) -> Value {
        self.all_in(&self.partition())
    }

    /// 读取 browser 分节的 enabled 开关（缺省 `true`：随 ava-server 自动启动）。
    ///
    /// 这是浏览器控制功能的唯一控制点：关闭时 daemon 不随服务启动、工具调用被
    /// 门禁拒绝；开启时 daemon 自动拉起（启动期或设置变更期）。
    pub fn browser_enabled_in(&self, partition: &UserPartition) -> bool {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .browser
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::browser_enabled_in`]。
    pub fn browser_enabled(&self) -> bool {
        self.browser_enabled_in(&self.partition())
    }

    /// 读取 changes 分节限额（缺省回退默认值；供 ChangesStore 装配注入，P3.2）。
    pub fn changes_limits_in(
        &self,
        partition: &UserPartition,
    ) -> crate::session_run::ChangesLimits {
        let state = self.state_in(partition);
        let state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let defaults = crate::session_run::ChangesLimits::default();
        let section = &state.changes;
        crate::session_run::ChangesLimits {
            max_files: section
                .get("max_files")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(defaults.max_files),
            max_records_per_session: section
                .get("max_records_per_session")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(defaults.max_records_per_session),
        }
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::changes_limits_in`]。
    pub fn changes_limits(&self) -> crate::session_run::ChangesLimits {
        self.changes_limits_in(&self.partition())
    }

    /// 读取 permission 分节（缺省回退默认值；供 AI 审核等运行时装配读取）。
    pub fn permission_in(&self, partition: &UserPartition) -> Value {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .permission
            .clone()
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::permission_in`]。
    pub fn permission(&self) -> Value {
        self.permission_in(&self.partition())
    }

    /// 读取 skillLearning 分节（缺省回退默认值；供 skill-learning 运行时门控实时读取）。
    pub fn skill_learning_in(&self, partition: &UserPartition) -> Value {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .skill_learning
            .clone()
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::skill_learning_in`]。
    pub fn skill_learning(&self) -> Value {
        self.skill_learning_in(&self.partition())
    }

    /// 读取 sandbox 分节（缺省回退默认值；供沙箱网络隔离装配实时读取）。
    pub fn sandbox_in(&self, partition: &UserPartition) -> Value {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sandbox
            .clone()
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::sandbox_in`]。
    pub fn sandbox(&self) -> Value {
        self.sandbox_in(&self.partition())
    }

    /// 读取沙箱执行模式（缺省 `auto`：按风险分流；供 `RunShell` 装配消费，
    /// 决定命令统一在沙箱中执行或按风险分流）。
    pub fn sandbox_exec_mode_in(&self, partition: &UserPartition) -> ava_toolkit::SandboxExecMode {
        self.sandbox_in(partition)
            .get("exec_mode")
            .and_then(Value::as_str)
            .map(ava_toolkit::SandboxExecMode::parse)
            .unwrap_or(ava_toolkit::SandboxExecMode::Auto)
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::sandbox_exec_mode_in`]。
    pub fn sandbox_exec_mode(&self) -> ava_toolkit::SandboxExecMode {
        self.sandbox_exec_mode_in(&self.partition())
    }

    /// 读取 comfy 分节（缺省回退默认值；供 ComfyUI 连接服务实时读取）。
    pub fn comfy_in(&self, partition: &UserPartition) -> Value {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .comfy
            .clone()
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::comfy_in`]。
    pub fn comfy(&self) -> Value {
        self.comfy_in(&self.partition())
    }

    /// 读取 tts 分节（缺省回退默认值；供 TTS 服务实时读取）。
    pub fn tts_in(&self, partition: &UserPartition) -> Value {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tts
            .clone()
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::tts_in`]。
    pub fn tts(&self) -> Value {
        self.tts_in(&self.partition())
    }

    /// 读取认证权威源（缺省 `local`；`square` = ava_square 企业账号权威）。
    pub fn auth_authority_in(&self, partition: &UserPartition) -> String {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .auth
            .get("authority")
            .and_then(Value::as_str)
            .unwrap_or("local")
            .to_string()
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::auth_authority_in`]。
    pub fn auth_authority(&self) -> String {
        self.auth_authority_in(&self.partition())
    }

    /// 已保存的广场注册中心地址（trim + 去尾斜杠；未配置返回 `None`）。
    ///
    /// 与自由函数 [`square_registry_url`] 不同：只看是否配置过，不要求
    /// `square.enabled`。企业登录/注册端点在请求未携带地址时兜底读取。
    pub fn saved_square_registry_url_in(&self, partition: &UserPartition) -> Option<String> {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .square
            .get("registry_url")
            .and_then(Value::as_str)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::saved_square_registry_url_in`]。
    pub fn saved_square_registry_url(&self) -> Option<String> {
        self.saved_square_registry_url_in(&self.partition())
    }

    /// 企业连接落盘（`square.registry_url` 的**唯一写入点**）：写广场地址 +
    /// 启用广场 + 权威源切 `square`，单次加锁原子落盘。企业注册/登录每次成功
    /// 都覆盖写入最新地址（员工换企业 / 企业换地址由登录动作自然完成）。
    pub fn connect_enterprise_in(
        &self,
        partition: &UserPartition,
        registry_url: &str,
    ) -> Result<(), String> {
        let state = self.state_in(partition);
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Value::Object(square) = &mut state.square {
            square.insert(
                "registry_url".into(),
                Value::String(registry_url.to_string()),
            );
            square.insert("enabled".into(), Value::Bool(true));
        }
        if let Value::Object(auth) = &mut state.auth {
            auth.insert("authority".into(), Value::String("square".into()));
        }
        Self::persist(partition, &state)
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::connect_enterprise_in`]。
    pub fn connect_enterprise(&self, registry_url: &str) -> Result<(), String> {
        self.connect_enterprise_in(&self.partition(), registry_url)
    }

    /// 本地登录/注册成功后的权威源回落（[`Self::connect_enterprise`] 的反向动作）：
    /// `auth.authority` 切回 `local`，`square.*` 配置保留（下次企业登录整体覆盖）。
    /// 否则同一台机器企业登录过一次后，本地账号永远拿不到 `local` 表单形态与
    /// 「企业内置模型」引导卡。
    pub fn reset_authority_to_local_in(&self, partition: &UserPartition) -> Result<(), String> {
        let state = self.state_in(partition);
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Value::Object(auth) = &mut state.auth {
            auth.insert("authority".into(), Value::String("local".into()));
        }
        Self::persist(partition, &state)
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::reset_authority_to_local_in`]。
    pub fn reset_authority_to_local(&self) -> Result<(), String> {
        self.reset_authority_to_local_in(&self.partition())
    }

    /// 更新指定分节并落盘。返回更新后的分节。
    pub fn update_section_in(
        &self,
        partition: &UserPartition,
        name: &str,
        patch: &Value,
    ) -> Result<Value, String> {
        let state = self.state_in(partition);
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let updated = match name {
            "permission" => {
                merge_permission(&mut state.permission, patch);
                state.permission.clone()
            }
            "devenv" => {
                merge_patch(&mut state.devenv, patch);
                state.devenv.clone()
            }
            "square" => {
                validate_square_patch(patch)?;
                merge_patch(&mut state.square, patch);
                state.square.clone()
            }
            "skillLearning" => {
                merge_patch(&mut state.skill_learning, patch);
                state.skill_learning.clone()
            }
            "browser" => {
                merge_patch(&mut state.browser, patch);
                state.browser.clone()
            }
            "telemetry" => {
                validate_telemetry_patch(patch)?;
                merge_patch(&mut state.telemetry, patch);
                state.telemetry.clone()
            }
            "sandbox" => {
                validate_sandbox_patch(patch)?;
                merge_patch(&mut state.sandbox, patch);
                state.sandbox.clone()
            }
            "comfy" => {
                validate_comfy_patch(patch)?;
                merge_patch(&mut state.comfy, patch);
                state.comfy.clone()
            }
            "tts" => {
                validate_tts_patch(patch)?;
                merge_patch(&mut state.tts, patch);
                state.tts.clone()
            }
            "changes" => {
                validate_changes_patch(patch)?;
                merge_patch(&mut state.changes, patch);
                state.changes.clone()
            }
            _ => return Err(format!("unknown settings section: {name}")),
        };
        Self::persist(partition, &state)?;
        Ok(updated)
    }

    /// 过渡包装（P6 删）：按进程级当前分区，内部走 [`Self::update_section_in`]。
    pub fn update_section(&self, name: &str, patch: &Value) -> Result<Value, String> {
        self.update_section_in(&self.partition(), name, patch)
    }
}

/// changes 分节校验：仅允许两个限额键且均为正整数（设防御上限防误配爆内存）。
fn validate_changes_patch(patch: &Value) -> Result<(), String> {
    const KEYS: [&str; 2] = ["max_files", "max_records_per_session"];
    const MAX_VALUE: u64 = 100_000;
    let Value::Object(map) = patch else {
        return Err("changes patch must be an object".to_string());
    };
    for key in map.keys() {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!("unknown changes key: {key}"));
        }
    }
    for key in KEYS {
        if let Some(value) = map.get(key) {
            let valid = value.as_u64().is_some_and(|n| n > 0 && n <= MAX_VALUE);
            if !valid {
                return Err(format!(
                    "changes.{key} must be a positive integer <= {MAX_VALUE}"
                ));
            }
        }
    }
    Ok(())
}

/// 将 defaults 中 base 缺失的顶层键补入 base（只补缺，不覆盖已有值）。
fn backfill_missing(base: &mut Value, defaults: &Value) {
    let (Value::Object(b), Value::Object(d)) = (base, defaults) else {
        return;
    };
    for (k, v) in d {
        if !b.contains_key(k) {
            b.insert(k.clone(), v.clone());
        }
    }
}

/// permission 分节合并：`reviewer` 子对象按键合并（前端只提交 `enabled` 开关，
/// 模型/超时/意图配额等服务端字段须保留），其余顶层键沿用浅合并。
fn merge_permission(base: &mut Value, patch: &Value) {
    let (Value::Object(b), Value::Object(p)) = (base, patch) else {
        return;
    };
    if let (Some(Value::Object(rp)), Some(Value::Object(rb))) =
        (p.get("reviewer"), b.get_mut("reviewer"))
    {
        for (k, v) in rp {
            if rb.contains_key(k) {
                rb.insert(k.clone(), v.clone());
            }
        }
    }
    for (k, v) in p {
        if k != "reviewer" && b.contains_key(k) {
            b.insert(k.clone(), v.clone());
        }
    }
}

/// 将 patch 的字段合并进 base（仅覆盖已存在的键）。
fn merge_patch(base: &mut Value, patch: &Value) {
    let (Value::Object(b), Value::Object(p)) = (base, patch) else {
        return;
    };
    for (k, v) in p {
        if b.contains_key(k) {
            b.insert(k.clone(), v.clone());
        }
    }
}

/// square 分节 patch 校验：`registry_url` 的唯一写入点是企业注册/登录成功的
/// 连接动作（用户决策 #5），设置接口拒收该键——绕过 UI 直接调接口也改不进去。
fn validate_square_patch(patch: &Value) -> Result<(), String> {
    if patch.get("registry_url").is_some() {
        return Err("registry_url 仅可经企业登录/注册写入，设置接口不接受修改".into());
    }
    Ok(())
}

/// telemetry 分节 patch 校验：endpoint 为合法 http(s) URL、采样率 0–1、
/// 自定义头为字符串键值且不含保留头（认证头经 `authorization` 字段路由进密钥存储）。
fn validate_telemetry_patch(patch: &Value) -> Result<(), String> {
    let get = |k: &str| patch.get(k);
    if let Some(v) = get("otlp_endpoint") {
        let s = v.as_str().ok_or("otlp_endpoint 必须为字符串")?;
        if !s.is_empty() && !is_http_url(s) {
            return Err("otlp_endpoint 须为 http(s):// URL（无需带 /v1/traces 后缀）".into());
        }
    }
    if let Some(v) = get("sample_ratio") {
        let r = v.as_f64().ok_or("sample_ratio 必须为数字")?;
        if !(0.0..=1.0).contains(&r) {
            return Err("sample_ratio 须在 0.0–1.0 之间".into());
        }
    }
    if let Some(v) = get("otlp_headers") {
        let map = v.as_object().ok_or("otlp_headers 必须为对象")?;
        for (k, val) in map {
            if !val.is_string() {
                return Err(format!("otlp_headers[{k}] 必须为字符串"));
            }
            let lower = k.to_ascii_lowercase();
            if RESERVED_HEADER_KEYS.contains(&lower.as_str()) {
                return Err(format!("otlp_headers 不允许保留头: {k}"));
            }
        }
    }
    Ok(())
}

/// 禁止用户经自定义头覆盖的保留头（认证走 `authorization` 字段 → 密钥存储）。
const RESERVED_HEADER_KEYS: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "user-agent",
    "authorization",
];

/// 受支持的网络隔离模式（none=无隔离 / isolated=禁网 / restricted=域名黑名单）。
const SANDBOX_NETWORK_MODES: &[&str] = &["none", "isolated", "restricted"];

/// 受支持的沙箱执行模式（auto=按风险分流 / sandboxed=统一沙箱内 /
/// direct=统一沙箱外）。
const SANDBOX_EXEC_MODES: &[&str] = &["auto", "sandboxed", "direct"];

/// sandbox 分节 patch 校验：`network_mode` 为受支持模式，`blocked_domains` 为
/// 非空白字符串数组（`restricted` 黑名单预留），`exec_mode` 为受支持执行模式。
fn validate_sandbox_patch(patch: &Value) -> Result<(), String> {
    if let Some(v) = patch.get("network_mode") {
        let s = v.as_str().ok_or("network_mode 必须为字符串")?;
        if !SANDBOX_NETWORK_MODES.contains(&s) {
            return Err(format!("network_mode 须为 {SANDBOX_NETWORK_MODES:?} 之一"));
        }
    }
    if let Some(v) = patch.get("exec_mode") {
        let s = v.as_str().ok_or("exec_mode 必须为字符串")?;
        if !SANDBOX_EXEC_MODES.contains(&s) {
            return Err(format!("exec_mode 须为 {SANDBOX_EXEC_MODES:?} 之一"));
        }
    }
    if let Some(v) = patch.get("blocked_domains") {
        let arr = v.as_array().ok_or("blocked_domains 必须为字符串数组")?;
        for d in arr {
            let s = d.as_str().ok_or("blocked_domains 必须为字符串数组")?;
            if s.trim().is_empty() || s.chars().any(char::is_whitespace) {
                return Err(format!("blocked_domains 项须为非空白域名: {s}"));
            }
        }
    }
    Ok(())
}

/// comfy 分节 patch 校验：`base_url` 为合法 http(s) URL（允许空串回退默认）。
fn validate_comfy_patch(patch: &Value) -> Result<(), String> {
    if let Some(v) = patch.get("base_url") {
        let s = v.as_str().ok_or("base_url 必须为字符串")?;
        if !s.is_empty() && !is_http_url(s) {
            return Err("base_url 须为 http(s):// URL".into());
        }
    }
    Ok(())
}

/// tts 分节 patch 校验：`engine`/`model`/`voice` 为非空白字符串，
/// `speed` 在 0.5–2.0（DashScope rate 参数合法值域）。
fn validate_tts_patch(patch: &Value) -> Result<(), String> {
    for key in ["engine", "model", "voice"] {
        if let Some(s) = patch.get(key) {
            let s = s.as_str().ok_or(format!("{key} 必须为字符串"))?;
            if s.trim().is_empty() {
                return Err(format!("{key} 不能为空白"));
            }
        }
    }
    if let Some(v) = patch.get("speed") {
        let speed = v.as_f64().ok_or("speed 必须为数字")?;
        if !(0.5..=2.0).contains(&speed) {
            return Err("speed 须在 0.5–2.0 之间".into());
        }
    }
    Ok(())
}

/// 宽松 http(s) URL 检查：scheme 正确、有 host、无空白字符。
fn is_http_url(s: &str) -> bool {
    let Some(rest) = s
        .strip_prefix("http://")
        .or_else(|| s.strip_prefix("https://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !s.chars().any(char::is_whitespace)
}

/// 读取 telemetry 分节为遥测文件配置（开关开启或端点非空时返回 `Some`）。
///
/// Authorization 值从 `secrets.json`（键 [`crate::secrets::TELEMETRY_AUTH_KEY`]）
/// 读出并注入 headers；供 `main` 装配阶段合并进 `Config::from_env_and_file`。
pub fn telemetry_config(data_dir: &std::path::Path) -> Option<ava_telemetry::TelemetryFileConfig> {
    let settings = AppSettings::instance(data_dir);
    // 实例级（部署级）消费者：显式读公共根，不走进程级当前分区。
    let telemetry = settings
        .all_in(&UserPartition::public(data_dir))
        .get("telemetry")?
        .clone();
    let enabled = telemetry
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let endpoint = telemetry
        .get("otlp_endpoint")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if !enabled && endpoint.is_empty() {
        return None;
    }
    let mut headers: Vec<(String, String)> = telemetry
        .get("otlp_headers")
        .and_then(Value::as_object)
        .map(|map| {
            let mut pairs: Vec<(String, String)> = map
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            pairs
        })
        .unwrap_or_default();
    if let Some(auth) = SecretStore::new(data_dir).ok().and_then(|s| {
        s.get_in(
            &UserPartition::public(data_dir),
            crate::secrets::TELEMETRY_AUTH_KEY,
        )
    }) {
        headers.push(("authorization".into(), auth));
    }
    Some(ava_telemetry::TelemetryFileConfig {
        enabled,
        otlp_endpoint: endpoint,
        otlp_headers: headers,
        sample_ratio: telemetry.get("sample_ratio").and_then(Value::as_f64),
    })
}

/// 读取落盘配置（文件不存在或解析失败时回退默认）。
fn load(path: &std::path::Path) -> AppSettingsFile {
    let mut file = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<AppSettingsFile>(&s).ok())
        .unwrap_or_else(|| AppSettingsFile {
            permission: default_permission(),
            devenv: default_devenv(),
            square: default_square(),
            skill_learning: default_skill_learning(),
            browser: default_browser(),
            telemetry: default_telemetry(),
            sandbox: default_sandbox(),
            comfy: default_comfy(),
            tts: default_tts(),
            auth: default_auth(),
            changes: default_changes(),
        });
    // 老配置文件缺少后续新增的顶层键（如 permission.reviewer）：补入默认值，
    // 否则 merge_patch 只覆盖已存在的键，前端的这些设置保存会被静默丢弃。
    backfill_missing(&mut file.permission, &default_permission());
    file
}

/// 解析分区设置文件的读路径（legacy 只读回退）。
///
/// 分区自身文件存在即用之；用户分区文件缺失而公共根同名文件存在时回退读取
/// 公共根（升级前写入的机器级设置，防升级后设置“丢失”）。公共分区
/// （`uid = None`）路径即公共根，无回退分支。写入一律落分区自身文件
/// （[`write_partition_file`]），故回退只决定初始状态，不会把用户写入混进公共根。
pub(crate) fn partition_read_path(
    data_dir: &Path,
    partition: &UserPartition,
    file: impl Fn(&UserPartition) -> PathBuf,
) -> PathBuf {
    let own = file(partition);
    if own.exists() || partition.uid().is_none() {
        return own;
    }
    let Some(name) = own.file_name() else {
        return own;
    };
    let legacy = data_dir.join(name);
    if legacy.exists() {
        legacy
    } else {
        own
    }
}

/// 写入分区设置文件（父目录不存在时自动创建）。
pub(crate) fn write_partition_file(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create settings dir: {e}"))?;
    }
    std::fs::write(path, contents).map_err(|e| format!("failed to write settings: {e}"))
}

/// 广场（ava_square）连接是否启用，以及注册中心地址。
///
/// 仅当 `square.enabled == true` 且 `registry_url` 非空时返回 `Some(url)`；
/// 否则返回 `None`（用于决定是否装配广场工具）。
pub fn square_registry_url(data_dir: &std::path::Path) -> Option<String> {
    square_conn(data_dir).map(|conn| conn.registry_url)
}

/// 广场加密技能包解密口令（settings `square.zip_password`，与 ava_square 服务端
/// `config.zip_password` 同源，D-A 决策）：未配置返回空串（加密包安装时明确报错）。
pub fn square_zip_password(data_dir: &std::path::Path) -> String {
    // 实例级（部署级）消费者：显式读公共根，不走进程级当前分区。
    AppSettings::instance(data_dir)
        .all_in(&UserPartition::public(data_dir))
        .get("square")
        .and_then(|square| square.get("zip_password"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 广场数字员工注册令牌（env `AVA_SQUARE_AGENT_TOKEN` > `square.agent_token` >
/// 固定默认值 [`DEFAULT_SQUARE_AGENT_TOKEN`]）。
///
/// 与 ava_square 侧 `agent_register_token` 同一密钥：广场的
/// `/square/v1/register`、`/square/v1/heartbeat` 校验它。默认值两端同源，
/// 因此不配置也能通；只有显式轮换时才需要两端同时设置环境变量。
pub fn square_agent_token(data_dir: &std::path::Path) -> String {
    if let Ok(v) = std::env::var("AVA_SQUARE_AGENT_TOKEN") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return v;
        }
    }
    AppSettings::instance(data_dir)
        .all_in(&UserPartition::public(data_dir))
        .get("square")
        .and_then(|square| square.get("agent_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SQUARE_AGENT_TOKEN)
        .to_string()
}

/// 广场 WS 总线连接配置（群聊 SquareBusClient 使用）。
#[derive(Debug, Clone)]
pub struct SquareConn {
    /// 注册中心 REST 地址（形如 `http://127.0.0.1:12340`）。
    pub registry_url: String,
    /// WS 总线共享密钥（须与 ava_square `data/config.json` 的 `websocket_key` 一致）。
    pub websocket_key: String,
    /// 上线时是否自动注册本实例卡片（square 重启/清库后靠重连补注册）。
    pub register_on_start: bool,
    /// 本实例 A2A 服务监听端口（注册时上报，广场据此回呼 A2A 接口）。
    pub instance_port: u16,
}

/// 读取广场连接配置（启用 + 地址非空时返回）；WS 密钥缺省回退 ava_square 默认值。
pub fn square_conn(data_dir: &std::path::Path) -> Option<SquareConn> {
    let settings = AppSettings::instance(data_dir);
    // 实例级（部署级）消费者：显式读公共根，不走进程级当前分区。
    let square = settings
        .all_in(&UserPartition::public(data_dir))
        .get("square")?
        .clone();
    let enabled = square
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return None;
    }
    let registry_url = square
        .get("registry_url")
        .and_then(Value::as_str)?
        .trim()
        .trim_end_matches('/')
        .to_string();
    if registry_url.is_empty() {
        return None;
    }
    let websocket_key = square
        .get("websocket_key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent-square-websocket-shared-32")
        .to_string();
    let register_on_start = square
        .get("register_on_start")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let instance_port = square
        .get("instance_port")
        .and_then(Value::as_u64)
        .unwrap_or(8765) as u16;
    Some(SquareConn {
        registry_url,
        websocket_key,
        register_on_start,
        instance_port,
    })
}

/// 实例对外展示信息（用户可配置），用于写入 A2A AgentCard 与广场注册。
#[derive(Debug, Clone)]
pub struct InstanceProfile {
    pub name: String,
    pub description: String,
    pub owner: String,
    /// 技能声明列表（AgentCard `skills`），用户可自定义多个技能。
    pub skills: Vec<InstanceSkill>,
}

/// 单个技能声明（AgentCard `skills[]` 项）。
#[derive(Debug, Clone)]
pub struct InstanceSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
}

/// 读取用户配置的实例展示信息（square 分节）；缺省回退内置默认值。
pub fn instance_profile(data_dir: &std::path::Path) -> InstanceProfile {
    let settings = AppSettings::instance(data_dir);
    // 实例级（部署级）消费者：显式读公共根，不走进程级当前分区。
    let square = settings
        .all_in(&UserPartition::public(data_dir))
        .get("square")
        .cloned()
        .unwrap_or_default();
    let get = |k: &str, dflt: &str| {
        square
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(dflt)
            .to_string()
    };
    // 技能声明：从 square.skills 数组读取；缺省回退内置的通用技能。
    let skills = square
        .get("skills")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let id = s.get("id").and_then(Value::as_str)?;
                    let name = s.get("name").and_then(Value::as_str).unwrap_or(id);
                    let description = s.get("description").and_then(Value::as_str).unwrap_or("");
                    let tags = s
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|t| {
                            t.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(InstanceSkill {
                        id: id.to_string(),
                        name: name.to_string(),
                        description: description.to_string(),
                        tags,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            vec![InstanceSkill {
                id: "general-purpose".to_string(),
                name: "general-purpose".to_string(),
                description: "通用任务委派与执行".to_string(),
                tags: vec!["a2a".to_string()],
            }]
        });
    InstanceProfile {
        name: get("instance_name", "Ava Instance"),
        description: get(
            "instance_description",
            "Ava 主智能体实例，通过 A2A 提供跨实例协作",
        ),
        owner: get("instance_owner", ""),
        skills,
    }
}

#[cfg(test)]
#[path = "app_settings_tests.rs"]
mod tests;
