//! 创作（Creative）服务：持有 `CreativeManager` 与 SQLite 连接池，
//! 负责任务类型默认配置与画布数据的持久化（存于 `user.db`）以及创作任务的提交/查询。
//!
//! 创作供应商与模型**不在此维护**：供应商统一存取于模型引擎模块（`providers` 表，
//! `name` 选择实现、端点固定、密钥复用 `provider:{name}`）；模型统一存取于模型引擎的
//! `models` 表（P1-f：`sync_models` 远端元数据 upsert、创作侧只读）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ava_creative::{CreativeDefaults, CreativeManager, CreativeModelView, CreativeProviderConfig};
use ava_providers::{create_model_source, is_known_creative_vendor, ModelSyncSource};
use rusqlite::params;

use crate::db::DbPool;
use crate::providers::{ModelStore, ProviderConfig, ProviderStore};
use crate::secrets::SecretStore;

/// 全局生成资产输出目录：`<workspace_root>/.ava/assets/generated`。
///
/// 未绑定工作空间的创作任务（全局回退）结果保存于此；该目录同时加入 files API
/// 允许根目录集合（见 `routes::files::allowed_roots`），供 Canvas 经
/// `/v1/files/base64` 读取预览。路径构造集中于此，避免两处字面量漂移。
pub fn global_generated_assets_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".ava").join("assets").join("generated")
}

/// 创作服务（内部持有 Manager、数据库连接池与统一供应商存储）。
pub struct CreativeService {
    manager: Arc<CreativeManager>,
    pool: DbPool,
    /// 统一供应商存储（与 AppState 共享，即模型引擎模块）：创作供应商统一由此存取
    /// （`providers` 表），创作侧只读。
    providers: Arc<Mutex<ProviderStore>>,
    /// 模型记录存储（与 AppState 共享）：创作模型统一存取于 `models` 表（P1-f）。
    models: Arc<ModelStore>,
    /// 数据目录：直接读取共用 `secrets.json`（key=`provider:{name}`，与聊天供应商一致）。
    data_dir: PathBuf,
    /// 当前座位槽：请求期分区解析按座位（未登录回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
}

impl CreativeService {
    /// 新建创作服务，基于 SQLite `user.db` 持久化。
    ///
    /// 生成资产：绑定工作空间的任务由工具层覆盖到 `<workspace>/assets/generated`；
    /// 未绑定（全局回退）保存到 `<workspace_root>/.ava/assets/generated`。
    ///
    /// 创作供应商由统一 `providers` 表承载（`name` 选择实现、端点固定），密钥**直接读
    /// 共用 `secrets.json`**（key=`provider:{name}`，与聊天供应商一致）；**模型不在此
    /// 维护**，统一存取于模型引擎的 `models` 表（由 `sync_models` 刷新、只读）。
    /// 本服务只负责业务实现（模型同步、任务提交/查询）。
    pub fn new(
        data_dir: &Path,
        seat: Arc<crate::seat::SeatSlot>,
        workspace_root: &Path,
        providers: Arc<Mutex<ProviderStore>>,
        models: Arc<ModelStore>,
    ) -> Self {
        let assets_dir = global_generated_assets_dir(workspace_root);
        let manager = Arc::new(CreativeManager::new(assets_dir));
        let pool = crate::db::init_db(data_dir).unwrap_or_else(|e| {
            // 数据库初始化失败属致命错误，直接 panic 暴露问题。
            panic!("初始化 user.db 失败: {e}")
        });
        let svc = Self {
            manager,
            pool,
            providers,
            models,
            data_dir: data_dir.to_path_buf(),
            seat,
        };
        svc.ensure_creative_providers(); // 确保统一 providers 表含创作预设（aliyun/openai/minimax）。
        svc.remove_retired_comfyui_provider(); // 清理退役供应商 comfyui 的存量行与密钥。
        svc.load_providers_into_manager(); // 将统一表（创作厂商子集）注册进 manager，供任务提交使用。
        svc.cleanup_retired_defaults(); // 清理引用已退役供应商的存量任务默认配置。
        svc.get_defaults(); // 启动时把 DB 中的默认配置同步进 manager。
        svc
    }

    /// 确保统一 `providers` 表含预设创作供应商（dashscope / openai / minimax / volcengine）。
    ///
    /// 创作供应商由统一 `providers` 表承载（A2/A3 迁移）：按 `name` 选择实现、端点固定、
    /// 密钥复用 `provider:{name}`。预设已由聊天供应商 seed，此处兜底补齐；已存在则跳过，
    /// 不覆盖聊天配置。
    fn ensure_creative_providers(&self) {
        const PRESETS: &[(&str, &str)] = &[
            ("dashscope", "https://dashscope.aliyuncs.com/api/v1"),
            ("openai", "https://api.openai.com/v1"),
            ("minimax", "https://api.minimaxi.com/v1"),
            ("volcengine", "https://ark.cn-beijing.volces.com/api/v3"),
        ];
        let mut store = self
            .providers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
        let partition = self.seat.partition_or_public(&self.data_dir);
        for (name, base_url) in PRESETS {
            if store.get(&partition, name).is_none() {
                let _ = store.put(
                    &partition,
                    ProviderConfig {
                        name: (*name).to_string(),
                        base_url: (*base_url).to_string(),
                    },
                );
            }
        }
    }

    /// 清理退役供应商 comfyui 的存量数据（`providers` 表行 + `provider:comfyui` 密钥）。
    ///
    /// comfyui 已不再以模型引擎供应商形态存在（工作流能力由 ComfyUI 连接模块承载），
    /// 此处移除历史版本遗留的供应商行与密钥，避免设置页出现无效条目。
    fn remove_retired_comfyui_provider(&self) {
        const RETIRED: &str = "comfyui";
        let partition = self.seat.partition_or_public(&self.data_dir);
        let removed = {
            let mut store = self
                .providers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            store.remove(&partition, RETIRED).unwrap_or_else(|e| {
                tracing::warn!("清理退役供应商 comfyui 配置行失败: {e}");
                false
            })
        };
        // 密钥复用统一 `provider:{name}` 体系，一并清理（key 不存在时 remove 亦为成功）。
        let secret_removed = SecretStore::new(&self.data_dir)
            .is_ok_and(|mut secrets| secrets.remove_in(&partition, &secret_key(RETIRED)).is_ok());
        if removed {
            tracing::info!(
                "已移除退役供应商 comfyui 的存量配置行（密钥清理完成：{secret_removed}）"
            );
        }
    }

    /// 清理引用已退役供应商 comfyui 的存量任务默认配置并回写持久层。
    fn cleanup_retired_defaults(&self) {
        const RETIRED: &str = "comfyui";
        let mut defaults = self.get_defaults();
        let before = defaults.len();
        defaults.retain(|_, entry| !entry.provider.eq_ignore_ascii_case(RETIRED));
        if defaults.len() == before {
            return;
        }
        match self.save_defaults(defaults) {
            Ok(()) => tracing::info!("已清理引用退役供应商 comfyui 的任务默认配置"),
            Err(e) => tracing::warn!("清理引用 comfyui 的存量默认配置失败: {e}"),
        }
    }

    /// 将统一 `providers` 表中已保存的创作供应商全部注册进 `CreativeManager`
    /// （密钥直接读 secrets.json），使 sync_models 与任务提交在服务启动后即可解析到对应 Provider。
    fn load_providers_into_manager(&self) {
        for config in self.list_providers() {
            let mut full = config;
            full.api_key = self.api_key(&full.id).unwrap_or_default();
            self.manager.upsert_config(full);
        }
    }

    pub fn manager(&self) -> Arc<CreativeManager> {
        Arc::clone(&self.manager)
    }

    // ---- 供应商（只读；配置/密钥由统一模型引擎管理） ----

    /// 读取某创作供应商的密钥——**直接读共用 `secrets.json`**（key=`provider:{name}`，
    /// 与聊天供应商一致）。每次按需构造 `SecretStore` 重新读文件，避免内存缓存与
    /// 运行时通过统一供应商设置新增/更新的密钥不同步。
    fn api_key(&self, provider_name: &str) -> Option<String> {
        let partition = self.seat.partition_or_public(&self.data_dir);
        SecretStore::new(&self.data_dir)
            .ok()?
            .get_in(&partition, &secret_key(provider_name))
    }

    /// 列出创作供应商——取统一 `providers` 表中 `name` ∈ 已知创作厂商集合的子集。
    pub fn list_providers(&self) -> Vec<CreativeProviderConfig> {
        let store = self
            .providers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
        let partition = self.seat.partition_or_public(&self.data_dir);
        let mut list: Vec<CreativeProviderConfig> = store
            .list(&partition)
            .into_iter()
            .filter(|cfg| is_known_creative_vendor(&cfg.name))
            .map(|cfg| CreativeProviderConfig {
                api_key: if self.api_key(&cfg.name).is_some() {
                    // 不回传明文；用占位符表示已配置。
                    "****".to_string()
                } else {
                    String::new()
                },
                id: cfg.name.clone(),
                name: cfg.name.clone(),
                provider_type: cfg.name.clone(),
                base_url: cfg.base_url,
                enabled: true,
            })
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    // ---- 模型（统一由模型引擎模块维护，创作侧只读） ----

    /// 同步某供应商的创作模型到模型引擎 `models` 表（P1-f-2），返回创作视图。
    ///
    /// `create_model_source` 按供应商 **`name`**（=`provider_id`）构造差异化模型源（各
    /// 实现端点**固定**，仅注入密钥）→ `list_models()` 产出统一 `ModelEntry`（kind 版，
    /// 一行一模型）→ 经 `ModelStore::upsert_synced` 写 `models` 记录：**只新增/更新远端
    /// 元数据，不删除本地已有模型**（解除 P12 互相覆盖；继承 provider 行配置与组键）→
    /// 由 `entry.task_abilities` 直接透传组成 `CreativeModelView` 返回。
    pub async fn sync_models(&self, provider_id: &str) -> Result<Vec<CreativeModelView>, String> {
        if !is_known_creative_vendor(provider_id) {
            return Err(format!(
                "unsupported creative provider by name: {provider_id}"
            ));
        }
        let api_key = self.api_key(provider_id).unwrap_or_default();
        let source = ModelSyncSource {
            id: provider_id.to_string(),
            api_key,
        };
        let client = create_model_source(&source)
            .ok_or_else(|| format!("unsupported creative provider by name: {provider_id}"))?;
        let entries = client.list_models().await; // Vec<ModelEntry>（kind 版）
                                                  // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
        let partition = self.seat.partition_or_public(&self.data_dir);
        // 远端创作模型写 models 记录（source=synced，base_url/protocol 留空继承）。
        for entry in &entries {
            self.models
                .upsert_synced(&partition, provider_id, entry)
                .map_err(|e| format!("写入模型记录失败: {e}"))?;
        }
        let views: Vec<CreativeModelView> = entries
            .into_iter()
            .map(|entry| CreativeModelView {
                task_abilities: entry.task_abilities.clone(),
                entry,
            })
            .collect();
        Ok(views)
    }

    /// 列出某供应商的创作模型——**从模型引擎 `models` 表读取**（P1-f-1），
    /// 按 `task_abilities` 非空过滤创作模型，任务能力由 `entry.task_abilities` 直接透传。
    pub fn list_models(&self, provider_id: &str) -> Vec<CreativeModelView> {
        // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
        let partition = self.seat.partition_or_public(&self.data_dir);
        self.models
            .list(&partition)
            .into_iter()
            .filter(|rec| rec.provider_name == provider_id && !rec.entry.task_abilities.is_empty())
            .map(|rec| CreativeModelView {
                task_abilities: rec.entry.task_abilities.clone(),
                entry: rec.entry,
            })
            .collect()
    }

    /// 清理 `creative_defaults` 中引用某模型的失效默认项（P1-f-3：模型删除联动）。
    ///
    /// 返回清理条数；清理失败不阻断删除流程（记 warn，返回 0）。
    pub fn purge_defaults_for_model(&self, provider_name: &str, model_id: &str) -> usize {
        let purged = self.pool.get_seated(&self.seat).ok().and_then(|conn| {
            conn.execute(
                "DELETE FROM creative_defaults WHERE provider_id = ?1 AND model_id = ?2",
                params![provider_name, model_id],
            )
            .ok()
        });
        match purged {
            Some(n) => {
                if n > 0 {
                    // 刷新 manager 内存态，避免工具执行时读到已删默认项。
                    self.get_defaults();
                }
                n
            }
            None => {
                tracing::warn!(
                    "清理创作默认值引用失败（provider={provider_name}, model={model_id}）"
                );
                0
            }
        }
    }

    // ---- 任务类型默认配置 ----

    pub fn get_defaults(&self) -> CreativeDefaults {
        let conn = match self.pool.get_seated(&self.seat) {
            Ok(c) => c,
            Err(_) => return self.manager.get_defaults(),
        };
        let mut stmt =
            match conn.prepare("SELECT task_type, provider_id, model_id FROM creative_defaults") {
                Ok(s) => s,
                Err(_) => return self.manager.get_defaults(),
            };
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                ava_creative::CreativeDefaultEntry {
                    provider: r.get(1)?,
                    model: r.get(2)?,
                },
            ))
        });
        let defaults = match rows {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => CreativeDefaults::new(),
        };
        // 同步到 manager 内存态，供工具执行时实时查询。
        self.manager.set_defaults(defaults.clone());
        defaults
    }

    /// 整体覆盖任务类型级默认配置并持久化。
    pub fn save_defaults(&self, defaults: CreativeDefaults) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute("DELETE FROM creative_defaults", [])
            .map_err(|e| format!("清空默认配置失败: {e}"))?;
        for (task_type, entry) in &defaults {
            if entry.provider.is_empty() || entry.model.is_empty() {
                continue;
            }
            conn.execute(
                "INSERT INTO creative_defaults (task_type, provider_id, model_id)
                 VALUES (?1, ?2, ?3)",
                params![task_type, entry.provider, entry.model],
            )
            .map_err(|e| format!("保存默认配置失败: {e}"))?;
        }
        self.manager.set_defaults(defaults);
        Ok(())
    }

    // ---- 画布 ----

    /// 列出所有已保存的画布（data 为 JSON 字符串）。
    pub fn list_canvases(&self) -> Vec<serde_json::Value> {
        let conn = match self.pool.get_seated(&self.seat) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare(
            "SELECT id, name, data, created_at, updated_at FROM creative_canvases ORDER BY updated_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |r| {
            let data: String = r.get(2)?;
            let parsed: serde_json::Value =
                serde_json::from_str(&data).unwrap_or(serde_json::Value::Null);
            Ok(serde_json::json!({
                "id": r.get::<_, String>(0)?,
                "name": r.get::<_, String>(1)?,
                "data": parsed,
                "created_at": r.get::<_, String>(3)?,
                "updated_at": r.get::<_, String>(4)?,
            }))
        });
        match rows {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 新增或更新画布（data 为 JSON 字符串）。
    pub fn save_canvas(&self, id: &str, name: &str, data: &str) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "INSERT INTO creative_canvases (id, name, data)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, data=excluded.data, updated_at=CURRENT_TIMESTAMP",
            params![id, name, data],
        )
        .map_err(|e| format!("保存画布失败: {e}"))?;
        Ok(())
    }

    /// 删除画布。
    pub fn delete_canvas(&self, id: &str) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute("DELETE FROM creative_canvases WHERE id = ?1", [id])
            .map_err(|e| format!("删除画布失败: {e}"))?;
        Ok(())
    }
}

/// 创作供应商密钥在共用 secrets.json 中的 key——**复用统一 `provider:{name}` 密钥体系**，
/// 与聊天供应商一致。
fn secret_key(provider_name: &str) -> String {
    format!("provider:{provider_name}")
}
