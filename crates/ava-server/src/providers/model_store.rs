//! 模型记录存储（SQLite `user.db`，`models` 表）。
//!
//! 模型是一等记录：每条记录持有请求配置（`base_url` / `protocol` 可空 =
//! 继承 providers 行默认，填值 = 模型覆盖）、能力全量（`entry_json` 序列化
//! [`ModelEntry`]）与独立密钥（SecretStore 键 `model:{provider_name}:{model_id}`，
//! 明文不落库、API 响应只回掩码）。
//!
//! providers 表为**可维护常量表**：builtin 种子幂等 upsert + custom 行可增删；
//! 行不持密钥、不内嵌模型清单。

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use ava_harness::transcript::UserPartition;
use ava_providers::capabilities::{ModelCapabilities, ModelKind};
use ava_providers::{ModelEntry, ModelPrice};

use crate::db::DbPool;
use crate::secrets::SecretStore;

/// 每模型密钥的 SecretStore 键：`model:{provider_name}:{model_id}`。
pub fn model_secret_key(provider_name: &str, model_id: &str) -> String {
    format!("model:{provider_name}:{model_id}")
}

/// 解析模型生效密钥：模型级键 `model:{p}:{m}` 优先，回退供应商组键 `provider:{p}`。
///
/// 路由索引预构建 Provider 实例时注入用（P1-e：模型级分发）。
pub fn model_or_group_key(
    secrets: &SecretStore,
    partition: &UserPartition,
    provider_name: &str,
    model_id: &str,
) -> Option<String> {
    secrets
        .get_in(partition, &model_secret_key(provider_name, model_id))
        .or_else(|| secrets.get_in(partition, &format!("provider:{provider_name}")))
}

/// providers 表行（builtin + custom，可维护常量表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderRow {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    pub base_url: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub builtin: bool,
}

impl ProviderRow {
    /// 行生效协议：显式 `protocol` 优先，缺省回退 openai 兼容。
    pub fn effective_protocol(&self) -> &str {
        self.protocol.as_deref().unwrap_or("openai")
    }
}

/// 一条模型记录（不含密钥——密钥只存 SecretStore）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRecord {
    /// `{provider_name}:{model_id}`。
    pub id: String,
    /// 所属供应商名（→ providers.name，创建后不可改）。
    pub provider_name: String,
    /// 上游模型名（创建后不可变；即发给上游的 model 字段）。
    pub model_id: String,
    /// 本地展示名，默认等于 model_id。
    pub display_name: String,
    /// 请求地址覆盖；`None` = 继承 providers.base_url。
    pub base_url: Option<String>,
    /// 协议覆盖；`None` = 继承 providers.protocol。
    pub protocol: Option<String>,
    /// 模型类型（snake_case：chat / embedding / image_generation / …）。
    pub kind: String,
    /// 能力/价格/raw/模态全量（序列化 ModelEntry）。
    pub entry: ModelEntry,
    /// 来源：manual（手动添加）| synced（目录/同步导入）。
    pub source: String,
    pub enabled: bool,
    /// 最近一次连通性测试结果（P1-4）：`true` 通过 / `false` 失败 / `None` 从未测试。
    #[serde(default)]
    pub last_test_ok: Option<bool>,
    /// 最近一次测试时间（UTC ISO-8601；`None` = 从未测试）。
    #[serde(default)]
    pub last_test_at: Option<String>,
}

impl ModelRecord {
    /// 生效 base_url：模型覆盖 ?? 供应商行默认。
    pub fn effective_base_url<'a>(&'a self, providers: &'a [ProviderRow]) -> Option<&'a str> {
        self.base_url.as_deref().or_else(|| {
            providers
                .iter()
                .find(|p| p.name == self.provider_name)
                .map(|p| p.base_url.as_str())
        })
    }

    /// 生效协议：模型覆盖 ?? 供应商行默认（行缺省回退 openai 兼容）。
    pub fn effective_protocol<'a>(&'a self, providers: &'a [ProviderRow]) -> Option<&'a str> {
        self.protocol.as_deref().or_else(|| {
            providers
                .iter()
                .find(|p| p.name == self.provider_name)
                .map(ProviderRow::effective_protocol)
        })
    }
}

/// PATCH 载荷：只更新显式提供的字段；**不含 `provider_name` / `model_id` / `id`**（不可变）。
#[derive(Debug, Clone, Default)]
pub struct ModelPatch {
    pub display_name: Option<String>,
    /// `None` = 不改；`Some(None)` = 置空回继承；`Some(Some(v))` = 覆盖。
    pub base_url: Option<Option<String>>,
    pub protocol: Option<Option<String>>,
    pub kind: Option<String>,
    pub enabled: Option<bool>,
    /// 能力对象整体替换（含采样/思考/窗口/工具轮数等子字段）。
    pub capabilities: Option<ModelCapabilities>,
    /// `entry.context_window`（输入上下文窗口）。
    pub context_window: Option<Option<u32>>,
    pub prices: Option<Vec<ModelPrice>>,
    /// 提供时重写该模型 SecretStore 键；不落表。
    pub api_key: Option<String>,
}

impl ModelPatch {
    /// 从 JSON body 按白名单提取（未知字段忽略；base_url/protocol 的
    /// null 与缺省区分：null = 置空回继承，缺省 = 不改）。
    pub fn from_json(body: &Value) -> std::result::Result<Self, String> {
        let mut patch = Self::default();
        if let Some(v) = body.get("display_name") {
            patch.display_name = Some(
                v.as_str()
                    .ok_or_else(|| "display_name 必须为字符串".to_string())?
                    .to_string(),
            );
        }
        patch.base_url = body
            .get("base_url")
            .is_some()
            .then(|| read_override_str_field(body, "base_url"))
            .transpose()?;
        patch.protocol = body
            .get("protocol")
            .is_some()
            .then(|| read_override_str_field(body, "protocol"))
            .transpose()?;
        if let Some(v) = body.get("kind") {
            patch.kind = Some(
                v.as_str()
                    .ok_or_else(|| "kind 必须为字符串".to_string())?
                    .to_string(),
            );
        }
        if let Some(v) = body.get("enabled") {
            patch.enabled = Some(
                v.as_bool()
                    .ok_or_else(|| "enabled 必须为布尔".to_string())?,
            );
        }
        if let Some(v) = body.get("capabilities") {
            patch.capabilities = Some(
                serde_json::from_value(v.clone())
                    .map_err(|e| format!("capabilities 反序列化失败: {e}"))?,
            );
        }
        if let Some(v) = body.get("context_window") {
            patch.context_window = Some(match v {
                Value::Null => None,
                Value::Number(n) => Some(
                    n.as_u64()
                        .ok_or_else(|| "context_window 必须为非负整数".to_string())?
                        as u32,
                ),
                _ => return Err("context_window 必须为整数或 null".into()),
            });
        }
        if let Some(v) = body.get("prices") {
            patch.prices = Some(
                serde_json::from_value(v.clone())
                    .map_err(|e| format!("prices 反序列化失败: {e}"))?,
            );
        }
        if let Some(v) = body.get("api_key") {
            patch.api_key = Some(
                v.as_str()
                    .ok_or_else(|| "api_key 必须为字符串".to_string())?
                    .to_string(),
            );
        }
        Ok(patch)
    }

    /// 是否未提供任何字段（拒绝空 PATCH）。
    pub fn is_empty(&self) -> bool {
        self.display_name.is_none()
            && self.base_url.is_none()
            && self.protocol.is_none()
            && self.kind.is_none()
            && self.enabled.is_none()
            && self.capabilities.is_none()
            && self.context_window.is_none()
            && self.prices.is_none()
            && self.api_key.is_none()
    }
}

/// 读取可空覆盖字符串字段：缺省 → `None`（不改）；null → `Some(None)`（置空）；字符串 → `Some(Some)`。
fn read_override_str_field(
    body: &Value,
    field: &str,
) -> std::result::Result<Option<String>, String> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{field} 必须为字符串或 null")),
    }
}

/// 模型存储错误（路由层映射：Conflict → 409，NotFound → 404，Invalid → 400，Backend → 500）。
#[derive(Debug, thiserror::Error)]
pub enum ModelStoreError {
    #[error("模型别名冲突：{0}")]
    Conflict(String),
    #[error("模型不存在：{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("模型存储错误：{0}")]
    Backend(String),
}

type Result<T> = std::result::Result<T, ModelStoreError>;

/// 模型记录存储：`models` / `model_policy` 表 + 每模型 SecretStore 键。
pub struct ModelStore {
    pool: DbPool,
    secrets: Arc<Mutex<SecretStore>>,
}

impl ModelStore {
    /// 打开（或创建）`user.db` 并构造存储（迁移幂等，与 ProviderStore 共库）。
    pub fn load(data_dir: &Path, secrets: Arc<Mutex<SecretStore>>) -> Self {
        let pool =
            crate::db::init_db(data_dir).unwrap_or_else(|e| panic!("初始化 user.db 失败: {e}"));
        Self::new(pool, secrets)
    }

    /// 复用既有连接池构造（main 与测试共用）。
    pub fn new(pool: DbPool, secrets: Arc<Mutex<SecretStore>>) -> Self {
        Self { pool, secrets }
    }

    /// 全量平铺模型记录（分组由前端做）；`entry_json` 反序列化失败的行跳过并告警。
    pub fn list(&self, partition: &UserPartition) -> Vec<ModelRecord> {
        self.query_records(partition, "1=1", [])
    }

    /// 按完整 id（`{provider}:{model_id}`）取一条记录。
    pub fn get(&self, partition: &UserPartition, id: &str) -> Option<ModelRecord> {
        self.query_records(partition, "id = ?1", [id])
            .into_iter()
            .next()
    }

    /// 按裸模型名取全部命中记录（裸名解析用；多命中由调用方报错提示带前缀）。
    pub fn get_by_model_name(&self, partition: &UserPartition, name: &str) -> Vec<ModelRecord> {
        self.query_records(partition, "model_id = ?1", [name])
    }

    /// `models` 表行数（迁移平移判空幂等用）。
    pub fn count(&self, partition: &UserPartition) -> usize {
        let conn = match self.pool.get_in(partition) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("ModelStore::count 获取连接失败: {e}");
                return 0;
            }
        };
        conn.query_row("SELECT COUNT(*) FROM models", [], |r| r.get::<_, i64>(0))
            .map(|n| n as usize)
            .unwrap_or(0)
    }

    /// 新增一条模型记录。
    ///
    /// 服务端强制覆写 `id` / `entry.id` / `entry.provider_id` / `entry.model_id` /
    /// `entry.name` / `entry.kind`（防 id 与主键漂移，不接受客户端传入值）；
    /// `UNIQUE(provider_name, model_id)` 冲突映射 [`ModelStoreError::Conflict`]（拒绝别名）；
    /// `api_key` 提供时写入该模型 SecretStore 键，表与响应均不落明文。
    pub fn insert(
        &self,
        partition: &UserPartition,
        mut rec: ModelRecord,
        api_key: Option<&str>,
    ) -> Result<ModelRecord> {
        rec.provider_name = rec.provider_name.trim().to_string();
        if rec.provider_name.is_empty() {
            return Err(ModelStoreError::Invalid("provider_name is required".into()));
        }
        if rec.model_id.trim().is_empty() {
            return Err(ModelStoreError::Invalid("model_id is required".into()));
        }
        rec.id = format!("{}:{}", rec.provider_name, rec.model_id);
        rec.display_name = if rec.display_name.trim().is_empty() {
            rec.model_id.clone()
        } else {
            rec.display_name
        };
        rec.kind = normalize_kind(&rec.kind);
        align_entry(&mut rec);

        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let entry_json = serde_json::to_string(&rec.entry)
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        let inserted = conn.execute(
            "INSERT INTO models (id, provider_name, model_id, display_name, base_url, protocol, kind, entry_json, source, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                rec.id,
                rec.provider_name,
                rec.model_id,
                rec.display_name,
                rec.base_url,
                rec.protocol,
                rec.kind,
                entry_json,
                rec.source,
                rec.enabled as i64,
            ],
        );
        if let Err(e) = inserted {
            if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
                return Err(ModelStoreError::Conflict(format!(
                    "模型 {} 已存在于供应商 {}（拒绝别名）",
                    rec.model_id, rec.provider_name
                )));
            }
            return Err(ModelStoreError::Backend(e.to_string()));
        }
        self.write_api_key(partition, &rec, api_key)?;
        Ok(rec)
    }

    /// 创作同步 upsert（P1-f-2）：远端创作模型写 `models` 记录。
    ///
    /// 已存在 → 仅更新远端推送元数据（display_name / kind / entry_json），
    /// 保留本地覆盖与选择（base_url / protocol / enabled / 密钥均不动）；
    /// 不存在 → 插入（`source = synced`，**复制语义**：行 base_url / protocol
    /// 即时复制进记录，组键 `provider:{name}` 复制为该模型的 SecretStore 键
    /// ——每模型一套完整配置，行后续编辑不牵连存量模型）。返回 `true` = 新增。
    pub fn upsert_synced(
        &self,
        partition: &UserPartition,
        provider_name: &str,
        entry: &ModelEntry,
    ) -> Result<bool> {
        let id = format!("{provider_name}:{}", entry.model_id);
        let entry_json =
            serde_json::to_string(entry).map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let updated = conn
            .execute(
                "UPDATE models SET display_name = ?2, kind = ?3, entry_json = ?4 WHERE id = ?1",
                params![id, entry.name, kind_to_str(entry.kind), entry_json],
            )
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        if updated > 0 {
            return Ok(false);
        }
        // 复制语义（仅新建）：行 base_url / protocol 即时快照 + 组键复制为模型级密钥。
        let row = self
            .list_provider_rows(partition)
            .into_iter()
            .find(|p| p.name == provider_name);
        let group_key = self
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(partition, &format!("provider:{provider_name}"));
        let rec = ModelRecord {
            id: String::new(),
            provider_name: provider_name.to_string(),
            model_id: entry.model_id.clone(),
            display_name: entry.name.clone(),
            base_url: row
                .as_ref()
                .map(|p| p.base_url.trim().to_string())
                .filter(|s| !s.is_empty()),
            protocol: row.as_ref().and_then(|p| p.protocol.clone()),
            kind: kind_to_str(entry.kind),
            entry: entry.clone(),
            source: "synced".to_string(),
            enabled: true,
            last_test_ok: None,
            last_test_at: None,
        };
        self.insert(partition, rec, group_key.as_deref())?;
        Ok(true)
    }

    /// builtin 清单镜像 upsert（D12 全量镜像语义，与 [`Self::upsert_synced`] 的
    /// 复制语义不同）：已存在 → 重写远端推送元数据（display_name / kind /
    /// entry_json）、复位 `enabled=1`、清空 base_url / protocol 覆盖（回继承
    /// square 行——builtin 行 UI 只读、不存在本地覆盖）；不存在 → 插入
    /// （`source = "builtin"`）。调用方：[`crate::square_models`] 注入与幂等重放。
    pub fn upsert_builtin(&self, partition: &UserPartition, rec: &ModelRecord) -> Result<()> {
        let entry_json = serde_json::to_string(&rec.entry)
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let updated = conn
            .execute(
                "UPDATE models SET display_name=?2, kind=?3, entry_json=?4, enabled=1, \
                 base_url=NULL, protocol=NULL, updated_at=CURRENT_TIMESTAMP WHERE id=?1",
                params![rec.id, rec.display_name, rec.kind, entry_json],
            )
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        if updated > 0 {
            return Ok(());
        }
        self.insert(partition, rec.clone(), None)?;
        Ok(())
    }

    /// 将本次清单外的 builtin 模型软删（`enabled=false`，保留历史会话引用），
    /// 返回受影响行数（D12）。
    pub fn disable_builtin_missing(
        &self,
        partition: &UserPartition,
        keep_ids: &[String],
    ) -> Result<usize> {
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let changed = if keep_ids.is_empty() {
            conn.execute(
                "UPDATE models SET enabled=0 WHERE source='builtin' AND enabled=1",
                [],
            )
        } else {
            let placeholders = std::iter::repeat("?")
                .take(keep_ids.len())
                .collect::<Vec<_>>()
                .join(", ");
            conn.execute(
                &format!(
                    "UPDATE models SET enabled=0 WHERE source='builtin' AND enabled=1 \
                     AND id NOT IN ({placeholders})"
                ),
                rusqlite::params_from_iter(keep_ids.iter()),
            )
        };
        changed.map_err(|e| ModelStoreError::Backend(e.to_string()))
    }

    /// 部分更新一条模型记录，返回更新后的完整记录。
    ///
    /// `provider_name` / `model_id` 不可变；`base_url` / `protocol` 支持置空（回继承）；
    /// `api_key` 提供时重写该模型 SecretStore 键。未提供的字段一律保持不变。
    pub fn update(
        &self,
        partition: &UserPartition,
        id: &str,
        patch: ModelPatch,
    ) -> Result<ModelRecord> {
        if patch.is_empty() {
            return Err(ModelStoreError::Invalid(
                "PATCH body 为空（无可更新字段）".into(),
            ));
        }
        let mut rec = self
            .get(partition, id)
            .ok_or_else(|| ModelStoreError::NotFound(id.to_string()))?;

        if let Some(name) = &patch.display_name {
            rec.display_name = name.clone();
        }
        if let Some(over) = patch.base_url {
            rec.base_url = over;
        }
        if let Some(over) = patch.protocol {
            rec.protocol = over;
        }
        if let Some(kind) = &patch.kind {
            rec.kind = normalize_kind(kind);
        }
        if let Some(enabled) = patch.enabled {
            rec.enabled = enabled;
        }
        if let Some(caps) = &patch.capabilities {
            rec.entry.capabilities = Some(caps.clone());
        }
        if let Some(over) = patch.context_window {
            rec.entry.context_window = over;
        }
        if let Some(prices) = &patch.prices {
            rec.entry.prices = prices.clone();
        }
        align_entry(&mut rec);

        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let entry_json = serde_json::to_string(&rec.entry)
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        let updated = conn
            .execute(
                "UPDATE models SET display_name=?2, base_url=?3, protocol=?4, kind=?5, entry_json=?6, enabled=?7, updated_at=CURRENT_TIMESTAMP
                 WHERE id=?1",
                params![
                    rec.id,
                    rec.display_name,
                    rec.base_url,
                    rec.protocol,
                    rec.kind,
                    entry_json,
                    rec.enabled as i64,
                ],
            )
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        if updated == 0 {
            return Err(ModelStoreError::NotFound(id.to_string()));
        }
        self.write_api_key(partition, &rec, patch.api_key.as_deref())?;
        Ok(rec)
    }

    /// 删除一条模型记录：同步删除该模型 SecretStore 键；若被 `model_policy`
    /// 引用则清空对应场景键并返回受影响场景（**不静默改写默认模型**）。
    /// 返回 `None` 表示记录不存在。
    pub fn delete(&self, partition: &UserPartition, id: &str) -> Result<Option<Vec<String>>> {
        let rec = match self.get(partition, id) {
            Some(r) => r,
            None => return Ok(None),
        };
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        conn.execute("DELETE FROM models WHERE id = ?1", [id])
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        let affected: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT scene FROM model_policy WHERE model_id = ?1")
                .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
            let rows = stmt
                .query_map([id], |r| r.get::<_, String>(0))
                .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
            rows.filter_map(std::result::Result::ok).collect()
        };
        if !affected.is_empty() {
            conn.execute("DELETE FROM model_policy WHERE model_id = ?1", [id])
                .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        }
        let key = model_secret_key(&rec.provider_name, &rec.model_id);
        if let Err(e) = self
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_in(partition, &key)
        {
            tracing::warn!("删除模型密钥 {key} 失败: {e}");
        }
        Ok(Some(affected))
    }

    // ---- 场景模型策略（`model_policy` 表；P2-a 单源）----

    /// 读单个场景策略指向的模型 id（无该场景行返回 `None`）。
    pub fn policy_get(&self, partition: &UserPartition, scene: &str) -> Option<String> {
        let conn = self.pool.get_in(partition).ok()?;
        conn.query_row(
            "SELECT model_id FROM model_policy WHERE scene = ?1",
            [scene],
            |r| r.get::<_, String>(0),
        )
        .ok()
    }

    /// 全量策略（`scene → model_id` 列表）。
    pub fn policy_all(&self, partition: &UserPartition) -> Vec<(String, String)> {
        let Ok(conn) = self.pool.get_in(partition) else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare("SELECT scene, model_id FROM model_policy") else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))) else {
            return Vec::new();
        };
        rows.filter_map(std::result::Result::ok).collect()
    }

    /// 写（upsert）单场景策略：`scene` 为主键，重复写入覆盖。
    pub fn policy_set(&self, partition: &UserPartition, scene: &str, model_id: &str) -> Result<()> {
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        conn.execute(
            "INSERT INTO model_policy (scene, model_id) VALUES (?1, ?2)
             ON CONFLICT(scene) DO UPDATE SET model_id = excluded.model_id, updated_at = CURRENT_TIMESTAMP",
            params![scene, model_id],
        )
        .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        Ok(())
    }

    /// 清空单场景策略（返回是否确有删除）。
    pub fn policy_clear(&self, partition: &UserPartition, scene: &str) -> bool {
        let Ok(conn) = self.pool.get_in(partition) else {
            return false;
        };
        conn.execute("DELETE FROM model_policy WHERE scene = ?1", [scene])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    /// 读 providers 表全部行（builtin + custom），按 name 排序。
    pub fn list_provider_rows(&self, partition: &UserPartition) -> Vec<ProviderRow> {
        let conn = match self.pool.get_in(partition) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare(
            "SELECT name, display_name, base_url, protocol, builtin FROM providers ORDER BY name",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |r| {
            let builtin: i64 = r.get(4)?;
            Ok(ProviderRow {
                name: r.get(0)?,
                display_name: r.get(1)?,
                base_url: r.get(2)?,
                protocol: r.get(3)?,
                builtin: builtin != 0,
            })
        });
        match rows {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 新增一个 custom 供应商行（`builtin` 由调用方定 0；重名 → Conflict）。
    pub fn insert_provider_row(&self, partition: &UserPartition, row: ProviderRow) -> Result<()> {
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let inserted = conn.execute(
            "INSERT INTO providers (name, base_url, display_name, protocol, builtin)
             VALUES (?1, ?2, ?3, ?4, 0)",
            params![row.name, row.base_url, row.display_name, row.protocol],
        );
        if let Err(e) = inserted {
            if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
                return Err(ModelStoreError::Conflict(format!(
                    "供应商 {} 已存在（name 创建后不可改）",
                    row.name
                )));
            }
            return Err(ModelStoreError::Backend(e.to_string()));
        }
        Ok(())
    }

    /// 删除一个 custom 供应商行；返回是否删除（不存在 → false）。
    pub fn delete_provider_row(&self, partition: &UserPartition, name: &str) -> Result<bool> {
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let removed = conn
            .execute("DELETE FROM providers WHERE name = ?1", [name])
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        Ok(removed > 0)
    }

    /// 确保 builtin 供应商行存在（[`crate::square_models`] square 行写入点）：
    /// 缺失 → 以 `builtin=1` 插入；已存在 → 仅当 base_url 与目标不一致时重写
    /// （D11 端口动态例外，square 行 UI 只读、不存在用户编辑）。返回是否已存在。
    pub fn ensure_builtin_provider_row(
        &self,
        partition: &UserPartition,
        row: ProviderRow,
    ) -> Result<bool> {
        let conn = self
            .pool
            .get_in(partition)
            .map_err(ModelStoreError::Backend)?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT base_url FROM providers WHERE name = ?1",
                [&row.name],
                |r| r.get(0),
            )
            .ok();
        match existing {
            Some(url) => {
                if url != row.base_url {
                    conn.execute(
                        "UPDATE providers SET base_url = ?2 WHERE name = ?1",
                        params![row.name, row.base_url],
                    )
                    .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
                }
                Ok(true)
            }
            None => {
                conn.execute(
                    "INSERT INTO providers (name, base_url, display_name, protocol, builtin)
                     VALUES (?1, ?2, ?3, ?4, 1)",
                    params![row.name, row.base_url, row.display_name, row.protocol],
                )
                .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
                Ok(false)
            }
        }
    }

    /// 组级更新 Key：重写组内**继承模型**的 SecretStore 键 + `provider:{name}`
    /// 组键，返回实际重写的模型数。
    ///
    /// 继承判定（无覆盖标记列，用键值比较启发式）：模型键缺失，或与旧组键
    /// 一致（迁移/创建时复制的副本）→ 视为继承副本，随组键一并重写；
    /// 与旧组键不同 → 视为用户独立覆盖键，**不受组级更新影响**
    /// （对齐验收契约「覆盖 Key 的模型不受影响」）。
    pub fn update_group_api_key(
        &self,
        partition: &UserPartition,
        provider_name: &str,
        api_key: &str,
    ) -> Result<usize> {
        let mut secrets = self
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old_group_key = secrets.get_in(partition, &format!("provider:{provider_name}"));
        let records = self.list(partition);
        let mut updated = 0usize;
        for rec in records.iter().filter(|r| r.provider_name == provider_name) {
            let key = model_secret_key(provider_name, &rec.model_id);
            let inherited = match secrets.get_in(partition, &key) {
                None => true,
                Some(k) => old_group_key.as_deref() == Some(k.as_str()),
            };
            if inherited {
                secrets
                    .set_in(partition, &key, api_key)
                    .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
                updated += 1;
            }
        }
        secrets
            .set_in(partition, &format!("provider:{provider_name}"), api_key)
            .map_err(|e| ModelStoreError::Backend(e.to_string()))?;
        Ok(updated)
    }

    /// 该模型密钥掩码（后四位），无密钥返回 `None`；仅展示，永不回明文。
    pub fn api_key_masked(
        &self,
        partition: &UserPartition,
        provider_name: &str,
        model_id: &str,
    ) -> Option<String> {
        let key = self
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(partition, &model_secret_key(provider_name, model_id))?;
        Some(mask_key(&key))
    }

    /// 记录模型级连通性测试结果（P1-4）：写 `last_test_ok` + `last_test_at`，
    /// 返回是否写入（记录不存在 → `false`）。
    pub fn record_test_result(&self, partition: &UserPartition, id: &str, ok: bool) -> bool {
        let Ok(conn) = self.pool.get_in(partition) else {
            return false;
        };
        conn.execute(
            "UPDATE models SET last_test_ok = ?2, last_test_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
            params![id, ok as i64],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    /// 记录供应商组级测试结果（P1-4）：组内全部模型行一并写入，返回受影响行数。
    pub fn record_provider_test(
        &self,
        partition: &UserPartition,
        provider_name: &str,
        ok: bool,
    ) -> usize {
        let Ok(conn) = self.pool.get_in(partition) else {
            return 0;
        };
        conn.execute(
            "UPDATE models SET last_test_ok = ?2, last_test_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE provider_name = ?1",
            params![provider_name, ok as i64],
        )
        .unwrap_or(0)
    }

    /// 写入该模型 SecretStore 键（`api_key` 为 `None` 或空串时跳过）。
    fn write_api_key(
        &self,
        partition: &UserPartition,
        rec: &ModelRecord,
        api_key: Option<&str>,
    ) -> Result<()> {
        let Some(key) = api_key.filter(|k| !k.is_empty()) else {
            return Ok(());
        };
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_in(
                partition,
                &model_secret_key(&rec.provider_name, &rec.model_id),
                key,
            )
            .map_err(|e| ModelStoreError::Backend(e.to_string()))
    }

    /// 按条件查询模型记录（反序列化失败的行跳过并告警）。
    fn query_records(
        &self,
        partition: &UserPartition,
        where_clause: &str,
        params: impl rusqlite::Params,
    ) -> Vec<ModelRecord> {
        let conn = match self.pool.get_in(partition) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("ModelStore 查询获取连接失败: {e}");
                return Vec::new();
            }
        };
        let sql = format!(
            "SELECT id, provider_name, model_id, display_name, base_url, protocol, kind, entry_json, source, enabled, last_test_ok, last_test_at FROM models WHERE {where_clause}"
        );
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("ModelStore 查询预编译失败: {e}");
                return Vec::new();
            }
        };
        let rows = match stmt.query_map(params, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, Option<i64>>(10)?,
                r.get::<_, Option<String>>(11)?,
            ))
        }) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("ModelStore 查询执行失败: {e}");
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                provider_name,
                model_id,
                display_name,
                base_url,
                protocol,
                kind,
                entry_json,
                source,
                enabled,
                last_test_ok,
                last_test_at,
            ) = match row {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("ModelStore 行读取失败: {e}");
                    continue;
                }
            };
            let entry: ModelEntry = match serde_json::from_str(&entry_json) {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!(model_id = %id, "entry_json 反序列化失败，跳过该行: {e}");
                    continue;
                }
            };
            out.push(ModelRecord {
                id,
                provider_name,
                model_id,
                display_name,
                base_url,
                protocol,
                kind,
                entry,
                source,
                enabled: enabled != 0,
                last_test_ok: last_test_ok.map(|v| v != 0),
                last_test_at,
            });
        }
        out
    }
}

/// kind 归一化为合法 snake_case（如 "Chat" → "chat"；非法值回退 "chat"）。
fn normalize_kind(kind: &str) -> String {
    kind_to_str(kind_from_str(kind))
}

/// 列存 kind（snake_case 字符串）↔ `ModelKind`。
pub fn kind_from_str(s: &str) -> ModelKind {
    serde_json::from_value(Value::String(s.to_string())).unwrap_or_default()
}

/// 序列化 `ModelKind` 为 snake_case 字符串（失败回退 "chat"）。
pub fn kind_to_str(kind: ModelKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "chat".into())
}

/// 对齐 entry 与记录不变量：id / provider_id / model_id / name / kind 与表列一致
/// （服务端权威，客户端传入值一律覆写）。
fn align_entry(rec: &mut ModelRecord) {
    rec.entry.id = rec.id.clone();
    rec.entry.provider_id = rec.provider_name.clone();
    rec.entry.model_id = rec.model_id.clone();
    rec.entry.name = rec.display_name.clone();
    rec.entry.kind = kind_from_str(&rec.kind);
    if let Some(caps) = &mut rec.entry.capabilities {
        caps.kind = Some(rec.entry.kind);
    }
}

/// 密钥掩码：仅展示后四位，不足四位全掩码。
fn mask_key(key: &str) -> String {
    let visible = 4;
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= visible {
        "*".repeat(chars.len())
    } else {
        let tail: String = chars[chars.len() - visible..].iter().collect();
        format!("****{tail}")
    }
}

#[cfg(test)]
#[path = "model_store_tests.rs"]
mod tests;
