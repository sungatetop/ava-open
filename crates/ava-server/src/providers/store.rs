//! Provider 行持久化存储（SQLite `user.db`，`providers` 表 + `settings` 表）。
//!
//! providers 表为**可维护常量表**（v14 定型：name / display_name / base_url /
//! protocol / builtin，行不持密钥、不内嵌模型清单）：
//! - 本模块仅存非敏感行配置（base_url）；密钥（api_key）存于 `SecretStore`
//!   （`secrets.json`，0600），key=`provider:{name}`。
//! - 默认对话模型以单一字符串（`provider:model`）存于 `settings` 表。
//! - 模型单源于 `models` 表（[`crate::providers::ModelStore`]），本模块不再持有模型清单。

use std::path::Path;

use rusqlite::params;

use ava_harness::transcript::UserPartition;

use crate::db::DbPool;
use crate::providers::router::ProviderConfig;

/// Provider 行持久化存储（基于 SQLite `user.db`）。
pub struct ProviderStore {
    pool: DbPool,
    default_model: Option<String>,
}

/// 校验 URL 是否合法（简单判断 scheme + host）。
fn is_valid_base_url(url: &str) -> bool {
    url::Url::parse(url)
        .map(|u| matches!(u.scheme(), "http" | "https") && !u.host_str().unwrap_or("").is_empty())
        .unwrap_or(false)
}

/// 内置（预设）供应商集合：首次启动自动 seed，**不允许删除**。
/// 对齐 `preset_providers()`（聊天预设）。
fn is_builtin_provider(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "openai" | "dashscope" | "minimax" | "deepseek" | "zhipu" | "moonshot"
    )
}

/// 预设供应商。首次启动 seed 进 user.db，API Key 留空。
/// 模型统一存于 `models` 表（经模型引擎同步/新增），本模块不预置模型。
fn preset_providers() -> Vec<ProviderConfig> {
    vec![
        ProviderConfig {
            name: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
        },
        ProviderConfig {
            name: "dashscope".into(),
            base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".into(),
        },
        ProviderConfig {
            name: "minimax".into(),
            base_url: "https://api.minimaxi.com/v1".into(),
        },
        ProviderConfig {
            name: "deepseek".into(),
            base_url: "https://api.deepseek.com/v1".into(),
        },
        ProviderConfig {
            name: "zhipu".into(),
            base_url: "https://open.bigmodel.cn/api/paas/v4/".into(),
        },
        ProviderConfig {
            name: "moonshot".into(),
            base_url: "https://api.moonshot.cn/v1".into(),
        },
    ]
}

impl ProviderStore {
    /// 打开（或创建）`user.db` 并加载全部 provider 行与默认模型。
    /// 若库中没有任何 provider，则自动写入预设供应商（API Key 留空）。
    pub fn load(data_dir: &Path) -> Self {
        let pool = crate::db::init_db(data_dir).unwrap_or_else(|e| {
            // 数据库初始化失败属致命错误，直接 panic 暴露问题。
            panic!("初始化 user.db 失败: {e}")
        });
        // 装配期（未登录）落公共根库；登录后运行期调用均显式传分区。
        let partition = UserPartition::public(data_dir);
        let mut store = Self {
            pool: pool.clone(),
            default_model: None,
        };
        if store.list(&partition).is_empty() {
            if let Err(e) = store.seed_presets(&partition) {
                eprintln!("seed preset providers failed: {e}");
            }
        }
        // 默认对话模型从 settings 表读取（空串 = 已清空）。
        let default_model = store
            .get_setting(&partition, "default_model")
            .filter(|v| !v.is_empty());
        Self {
            pool,
            default_model,
        }
    }

    /// 读取一个设置项（settings 键值表）。
    fn get_setting(&self, partition: &UserPartition, key: &str) -> Option<String> {
        let conn = self.pool.get_in(partition).ok()?;
        conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .ok()
    }

    /// 写入一个设置项（settings 键值表）。
    fn set_setting(&self, partition: &UserPartition, key: &str, value: &str) -> Result<(), String> {
        let conn = self.pool.get_in(partition)?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|e| format!("写入设置失败: {e}"))?;
        Ok(())
    }

    /// 写入预设供应商，API Key 留空。
    fn seed_presets(&mut self, partition: &UserPartition) -> Result<(), String> {
        for preset in preset_providers() {
            self.insert_raw(partition, preset)?;
        }
        Ok(())
    }

    /// 直接写入一个 provider 行（跳过 base_url 校验），用于 seed 预设供应商。
    fn insert_raw(&self, partition: &UserPartition, cfg: ProviderConfig) -> Result<(), String> {
        let conn = self.pool.get_in(partition)?;
        conn.execute(
            "INSERT INTO providers (name, base_url, display_name, builtin)
             VALUES (?1, ?2, ?1, 1)
             ON CONFLICT(name) DO UPDATE SET
                base_url=excluded.base_url,
                updated_at=CURRENT_TIMESTAMP",
            params![cfg.name, cfg.base_url],
        )
        .map_err(|e| format!("写入 provider 失败: {e}"))?;
        Ok(())
    }

    pub fn list(&self, partition: &UserPartition) -> Vec<ProviderConfig> {
        let conn = match self.pool.get_in(partition) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare("SELECT name, base_url FROM providers") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |r| {
            Ok(ProviderConfig {
                name: r.get(0)?,
                base_url: r.get(1)?,
            })
        });
        let mut list: Vec<ProviderConfig> = match rows {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => Vec::new(),
        };
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    pub fn get(&self, partition: &UserPartition, name: &str) -> Option<ProviderConfig> {
        self.list(partition).into_iter().find(|c| c.name == name)
    }

    pub fn default_model(&self) -> Option<&str> {
        self.default_model.as_deref()
    }

    pub fn set_default_model(&mut self, partition: &UserPartition, model: String) {
        self.default_model = Some(model.clone());
        // 持久化到 settings 表。
        let _ = self.set_setting(partition, "default_model", &model);
        tracing::info!(model = %model, "store.set_default_model: 内存与 settings 表已更新");
    }

    /// 新增或覆盖一个 provider 行。校验通过后写入。
    pub fn put(&mut self, partition: &UserPartition, cfg: ProviderConfig) -> Result<(), String> {
        let name = cfg.name.trim().to_string();
        if name.is_empty() {
            return Err("provider name is required".into());
        }
        if !is_valid_base_url(&cfg.base_url) {
            return Err(format!("invalid base_url: {}", cfg.base_url));
        }
        let conn = self.pool.get_in(partition)?;
        conn.execute(
            "INSERT INTO providers (name, base_url)
             VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET
                base_url=excluded.base_url,
                updated_at=CURRENT_TIMESTAMP",
            params![name, cfg.base_url],
        )
        .map_err(|e| format!("保存 provider 失败: {e}"))?;
        Ok(())
    }

    /// 删除一个 provider 行。内置（预设）供应商不允许删除；
    /// 若默认模型属于被删供应商，则清空默认模型（模型级默认由 model_policy 承接）。
    pub fn remove(&mut self, partition: &UserPartition, name: &str) -> Result<bool, String> {
        if is_builtin_provider(name) {
            return Err(format!("内置供应商不允许删除: {name}"));
        }
        let conn = self.pool.get_in(partition)?;
        let removed = conn
            .execute("DELETE FROM providers WHERE name = ?1", [name])
            .map_err(|e| format!("删除 provider 失败: {e}"))?;
        if removed == 0 {
            return Ok(false);
        }
        // 若默认模型属于被删的 provider，则清空（settings 键同步清掉）。
        if let Some(dm) = &self.default_model {
            if dm.split_once(':').is_some_and(|(p, _)| p == name) {
                self.default_model = None;
                let _ = self.set_setting(partition, "default_model", "");
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
