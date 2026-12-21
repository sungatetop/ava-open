//! 独立密钥存储（v2：AES-256-GCM 密文落盘）。
//!
//! - 密文格式：`v2:{nonce_b64}:{ciphertext_b64}`；AAD 绑定键名，密文挪键解密必失败。
//! - 主密钥：32 字节 CSPRNG 随机生成，落 `<state_dir>/keys/master.key`（POSIX 0600）；
//!   `AVA_MASTER_KEY`（hex / base64）可注入既有主密钥（换机 / 备份恢复），优先于文件。
//! - 落盘结构：`{"version": 2, "data": {键: 密文}}`；旧明文 `secrets.json` 首启自动
//!   整库重加密（tmp + rename 原子替换，不保留明文旧文件）。
//! - `set` / `remove` 前实时重读磁盘（同步其他实例的写入，防丢更新）；
//!   JSON 损坏 / 解密失败一律 fail loud，不做静默清库。
//! - API 密钥存于分区私有文件，settings.json 仅存非敏感配置。
//! - **用户分区显式化**：所有操作显式携带 [`UserPartition`]（构造期固定的分区
//!   路径，去进程级化目标形态）；明文缓存按分区 uid 键控，多分区互不干扰，
//!   构造惰性（不读磁盘），分区数据首次操作时加载。过渡期保留按进程级当前
//!   分区操作的旧签名（B1 调用点显式化后清零，P6 删）。

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rand::RngCore;

use ava_harness::transcript::UserPartition;

/// 密文值自描述版本前缀。
const CIPHERTEXT_PREFIX: &str = "v2:";
/// 落盘 JSON 结构版本（`{"version": 2, "data": {...}}`）。
const FORMAT_VERSION: u64 = 2;
/// AES-256 主密钥长度（字节）。
const MASTER_KEY_LEN: usize = 32;
/// GCM nonce 长度（字节）。
const NONCE_LEN: usize = 12;
/// 主密钥注入环境变量（hex / base64）。
const MASTER_KEY_ENV: &str = "AVA_MASTER_KEY";

/// 遥测 OTLP 认证值（Authorization 头）在密钥存储中的键。
pub const TELEMETRY_AUTH_KEY: &str = "telemetry:otlp";

/// ComfyUI 实例 API Token（可选 Bearer）在密钥存储中的键。
pub const COMFY_TOKEN_KEY: &str = "comfy:api_token";

/// git 远端 host 凭据在密钥存储中的键前缀（`git:{host}`，如 `git:github.com`）。
pub const GIT_SECRET_PREFIX: &str = "git:";

/// 构造 git 远端 host 凭据的密钥键（host 小写归一）。
pub fn git_host_key(host: &str) -> String {
    format!("{GIT_SECRET_PREFIX}{}", host.trim().to_ascii_lowercase())
}

#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("crypto: {0}")]
    Crypto(String),
    #[error("master key: {0}")]
    MasterKey(String),
    #[error("format: {0}")]
    Format(String),
    #[error("empty value for key `{0}`")]
    EmptyValue(String),
}

type Result<T> = std::result::Result<T, SecretsError>;

/// 密钥存储：分区私有 `secrets.json`（AES-256-GCM 密文，权限受限 POSIX 0600），
/// 主密钥 `<分区>/keys/master.key`（该分区首次操作时加载）。
///
/// 所有操作显式携带 [`UserPartition`]；明文缓存按分区 uid 键控，`set_in` /
/// `remove_in` 写前重读该分区磁盘（跨实例新鲜性），读路径惰性加载一次后走缓存。
pub struct SecretStore {
    /// 主密钥注入值（`AVA_MASTER_KEY`，构造期读取一次；部署级配置，分区无关）。
    env_key: Option<String>,
    /// 明文缓存，按分区 uid 键控（`None` = 匿名公共根）；构造期不读磁盘，
    /// 分区数据首次操作时惰性加载，多分区互不干扰。
    cache: std::sync::RwLock<HashMap<Option<Arc<str>>, CacheState>>,
}

/// 单分区明文缓存状态：键值 + 该分区主密钥（entry 存在即已加载）。
#[derive(Debug, Default)]
struct CacheState {
    keys: HashMap<String, String>,
    master_key: Option<[u8; MASTER_KEY_LEN]>,
}

impl SecretStore {
    /// 惰性构造：不在构造期读磁盘 / 落盘（装配可早于登录，避免把公共根当
    /// 分区重建）；`AVA_MASTER_KEY` 构造期读取一次，分区数据首次操作时加载。
    /// 基目录参数已无用（分区由调用方显式传入），保留签名仅减少调用点改动，P6 清。
    pub fn new(_state_dir: &Path) -> Result<Self> {
        let env_key = std::env::var(MASTER_KEY_ENV).ok().filter(|v| !v.is_empty());
        Self::new_with_master_key(_state_dir, env_key.as_deref())
    }

    /// 主密钥注入点（`env_key` 模拟 `AVA_MASTER_KEY` 的取值），便于测试覆盖 env 分支。
    /// 基目录仅保留在调用方（分区显式传参），构造期不持有路径。
    fn new_with_master_key(_state_dir: &Path, env_key: Option<&str>) -> Result<Self> {
        Ok(Self {
            env_key: env_key.map(std::string::ToString::to_string),
            cache: std::sync::RwLock::new(HashMap::new()),
        })
    }

    /// 缓存键：分区 uid（`None` = 匿名公共根）。
    fn cache_key(partition: &UserPartition) -> Option<Arc<str>> {
        partition.uid().map(Arc::from)
    }

    /// 读路径缓存入口：分区未加载则加载；加载失败告警并按空态返回（读不阻断）。
    fn ensure_loaded(
        &self,
        partition: &UserPartition,
        map: &mut HashMap<Option<Arc<str>>, CacheState>,
    ) {
        let key = Self::cache_key(partition);
        if map.contains_key(&key) {
            return;
        }
        match self.load_partition(partition) {
            Ok(state) => {
                map.insert(key, state);
            }
            Err(e) => {
                tracing::warn!(error = %e, "secrets: 分区加载失败（按空态返回）");
            }
        }
    }

    /// 从分区磁盘重读并解密整库，返回该分区的明文缓存态
    ///（含旧明文首载迁移；同步其他实例写入）。
    fn load_partition(&self, partition: &UserPartition) -> Result<CacheState> {
        let master_key =
            load_or_generate_master_key(&partition.secrets_keys_dir(), self.env_key.as_deref())?;
        let path = partition.secrets_file();
        let mut keys = HashMap::new();
        let legacy = if path.exists() {
            let raw = fs::read_to_string(&path)?;
            parse_store_file(&raw, &master_key, &mut keys)?
        } else {
            false
        };
        let state = CacheState {
            keys,
            master_key: Some(master_key),
        };
        if legacy {
            self.persist_partition(partition, &state)?;
        }
        Ok(state)
    }

    /// 整库加密落盘到分区：`{"version": 2, "data": {键: 密文}}`（tmp + rename 原子写）。
    fn persist_partition(&self, partition: &UserPartition, state: &CacheState) -> Result<()> {
        let master_key = state
            .master_key
            .ok_or_else(|| SecretsError::MasterKey("主密钥未加载".into()))?;
        let mut data = serde_json::Map::with_capacity(state.keys.len());
        for (name, value) in &state.keys {
            data.insert(
                name.clone(),
                serde_json::Value::String(encrypt_value(value, &master_key, name)?),
            );
        }
        let mut root = serde_json::Map::with_capacity(2);
        root.insert(
            "version".to_string(),
            serde_json::Value::from(FORMAT_VERSION),
        );
        root.insert("data".to_string(), serde_json::Value::Object(data));
        let payload = serde_json::to_string_pretty(&serde_json::Value::Object(root))?;
        let path = partition.secrets_file();
        // env 注入主密钥时不落 master.key，分区根目录可能尚未创建。
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_private(&path, &payload)
    }

    /// 读取分区中某键（克隆返回：缓存由内部 `RwLock` 保护，无法外借字符串切片；
    /// 分区未加载时惰性加载，加载失败按空态返回并告警，读路径不阻断）。
    pub fn get_in(&self, partition: &UserPartition, key: &str) -> Option<String> {
        let mut map = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded(partition, &mut map);
        map.get(&Self::cache_key(partition))
            .and_then(|state| state.keys.get(key))
            .cloned()
    }

    /// 写入分区中某键（write-only：空值视为不存在，直接报错，调用方清值用
    /// [`Self::remove_in`]）。写前实时重读该分区磁盘（同步其他实例的写入，
    /// 防丢更新）；失败 fail loud，不更新缓存。
    pub fn set_in(&mut self, partition: &UserPartition, key: &str, value: &str) -> Result<()> {
        if value.is_empty() {
            return Err(SecretsError::EmptyValue(key.to_string()));
        }
        let mut map = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = self.load_partition(partition)?;
        state.keys.insert(key.to_string(), value.to_string());
        self.persist_partition(partition, &state)?;
        map.insert(Self::cache_key(partition), state);
        Ok(())
    }

    /// 删除分区中某键（写前实时重读该分区磁盘，同 [`Self::set_in`]）。
    pub fn remove_in(&mut self, partition: &UserPartition, key: &str) -> Result<()> {
        let mut map = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = self.load_partition(partition)?;
        state.keys.remove(key);
        self.persist_partition(partition, &state)?;
        map.insert(Self::cache_key(partition), state);
        Ok(())
    }

    /// 分区中是否含某键（惰性加载语义同 [`Self::get_in`]）。
    pub fn contains_in(&self, partition: &UserPartition, key: &str) -> bool {
        let mut map = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded(partition, &mut map);
        map.get(&Self::cache_key(partition))
            .is_some_and(|state| state.keys.contains_key(key))
    }

    /// 分区中全部键名快照（克隆返回：缓存由内部 `RwLock` 保护，无法外借迭代器）。
    pub fn keys_in(&self, partition: &UserPartition) -> Vec<String> {
        let mut map = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded(partition, &mut map);
        map.get(&Self::cache_key(partition))
            .map(|state| state.keys.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// 解析 `secrets.json` 到明文 map；返回是否含旧明文条目（需整库重加密迁移）。
/// 旧格式（顶层即键值 map）与 v2 结构中无 `v2:` 前缀的值均视为明文迁移；
/// JSON 损坏 / 密文解密失败 fail loud，不做静默清库。
fn parse_store_file(
    raw: &str,
    master_key: &[u8; MASTER_KEY_LEN],
    out: &mut HashMap<String, String>,
) -> Result<bool> {
    let value: serde_json::Value = serde_json::from_str(raw)?;
    let Some(root) = value.as_object() else {
        return Err(SecretsError::Format(
            "root is not a JSON object".to_string(),
        ));
    };
    let mut legacy = false;
    let entries: serde_json::Map<String, serde_json::Value> =
        match root.get("version").and_then(serde_json::Value::as_u64) {
            Some(FORMAT_VERSION) => root
                .get("data")
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| SecretsError::Format("`data` object missing".to_string()))?
                .clone(),
            Some(other) => {
                return Err(SecretsError::Format(format!(
                    "unsupported format version {other}"
                )));
            }
            None => {
                legacy = true;
                root.clone()
            }
        };
    for (name, value) in entries {
        let Some(text) = value.as_str() else {
            return Err(SecretsError::Format(format!(
                "non-string value for key `{name}`"
            )));
        };
        if let Some(ciphertext) = text.strip_prefix(CIPHERTEXT_PREFIX) {
            let plaintext = decrypt_value(ciphertext, master_key, &name)?;
            out.insert(name, plaintext);
        } else {
            out.insert(name, text.to_string());
            legacy = true;
        }
    }
    Ok(legacy)
}

/// AES-256-GCM 加密单条值：随机 96-bit nonce（CSPRNG，一次性），AAD 绑定键名。
fn encrypt_value(
    plaintext: &str,
    master_key: &[u8; MASTER_KEY_LEN],
    key_name: &str,
) -> Result<String> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher_for(master_key)
        .encrypt(
            nonce,
            Payload {
                msg: plaintext.as_bytes(),
                aad: key_name.as_bytes(),
            },
        )
        .map_err(|_| SecretsError::Crypto(format!("encrypt failed for key `{key_name}`")))?;
    Ok(format!(
        "{CIPHERTEXT_PREFIX}{}:{}",
        BASE64.encode(nonce_bytes),
        BASE64.encode(ciphertext)
    ))
}

/// 解密单条密文（AAD 绑定键名）。错误信息只含键名与类别，不带密文 / 明文片段。
fn decrypt_value(
    ciphertext: &str,
    master_key: &[u8; MASTER_KEY_LEN],
    key_name: &str,
) -> Result<String> {
    let (nonce_b64, body_b64) = ciphertext.split_once(':').ok_or_else(|| {
        SecretsError::Crypto(format!("malformed ciphertext for key `{key_name}`"))
    })?;
    let nonce_bytes = BASE64
        .decode(nonce_b64)
        .map_err(|_| SecretsError::Crypto(format!("nonce decode failed for key `{key_name}`")))?;
    if nonce_bytes.len() != NONCE_LEN {
        return Err(SecretsError::Crypto(format!(
            "invalid nonce length for key `{key_name}`"
        )));
    }
    let body = BASE64.decode(body_b64).map_err(|_| {
        SecretsError::Crypto(format!("ciphertext decode failed for key `{key_name}`"))
    })?;
    let plaintext = cipher_for(master_key)
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &body,
                aad: key_name.as_bytes(),
            },
        )
        .map_err(|_| SecretsError::Crypto(format!("decrypt failed for key `{key_name}`")))?;
    String::from_utf8(plaintext)
        .map_err(|_| SecretsError::Crypto(format!("plaintext not utf8 for key `{key_name}`")))
}

fn cipher_for(master_key: &[u8; MASTER_KEY_LEN]) -> Aes256Gcm {
    Aes256Gcm::new(GenericArray::from_slice(master_key))
}

/// 加载或生成主密钥：`env_key`（`AVA_MASTER_KEY`，hex / base64）优先；
/// 其次 `<key_dir>/master.key`（缺失则 32 字节 CSPRNG 生成并落盘）。
/// env 值非法或既有主密钥损坏一律 fail loud（不静默重生成，避免既有密文变废）。
fn load_or_generate_master_key(
    key_dir: &Path,
    env_key: Option<&str>,
) -> Result<[u8; MASTER_KEY_LEN]> {
    if let Some(value) = env_key {
        return parse_master_key(value);
    }
    let path = key_dir.join("master.key");
    if path.exists() {
        let raw = fs::read_to_string(&path)?;
        parse_master_key(raw.trim())
    } else {
        let key: [u8; MASTER_KEY_LEN] = rand::random();
        fs::create_dir_all(key_dir)?;
        write_private(&path, &format!("{}\n", BASE64.encode(key)))?;
        Ok(key)
    }
}

/// 解析主密钥：64 位 hex 或 base64（解码后须为 32 字节）。
fn parse_master_key(value: &str) -> Result<[u8; MASTER_KEY_LEN]> {
    let value = value.trim();
    let bytes: Vec<u8> =
        if value.len() == 2 * MASTER_KEY_LEN && value.bytes().all(|b| b.is_ascii_hexdigit()) {
            (0..MASTER_KEY_LEN)
                .map(|i| u8::from_str_radix(&value[2 * i..2 * i + 2], 16))
                .collect::<std::result::Result<_, _>>()
                .map_err(|_| SecretsError::MasterKey("invalid master key hex".to_string()))?
        } else {
            BASE64.decode(value).map_err(|_| {
                SecretsError::MasterKey(
                    "invalid master key: expected 32-byte hex or base64".to_string(),
                )
            })?
        };
    if bytes.len() != MASTER_KEY_LEN {
        return Err(SecretsError::MasterKey(format!(
            "master key must be {MASTER_KEY_LEN} bytes, got {}",
            bytes.len()
        )));
    }
    bytes
        .try_into()
        .map_err(|_: Vec<u8>| SecretsError::MasterKey("master key length mismatch".to_string()))
}

/// 以受限权限原子写文件（tmp + rename）：POSIX 0600，Windows 普通写（无 POSIX 权限位）。
fn write_private(path: &Path, data: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o600);
        fs::set_permissions(&tmp, perms)?;
    }
    // rename 保留 tmp 文件的权限位，0600 随之落定。
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
