//! Plugin manager: install / list / enable / uninstall / config, backed by
//! SQLite `user.db` (DbPool) + filesystem plugin directories.
//!
//! Adapted to ava-server's rusqlite
//! `DbPool` (no storage abstraction needed — the pool is the single store).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::params;
use serde_json::Value;

use crate::db::DbPool;
use crate::utils::paths;

use super::model::{PluginInfo, PluginMcpComponent, PluginRuntimeInfo};
use super::scan::{
    copy_dir_all, load_metadata_from_dir, resolve_plugin_document_path, scan_components,
};

/// 同 id 插件目录去重：保留一个，优先「目录名 == 插件名」的规范安装目录。
///
/// DB 以 id 为唯一状态键；播种副本（目录名 ≠ plugin.json `name`）与安装产物
/// 并存时（历史脏数据）只应展示一条。
fn dedup_by_id(candidates: Vec<(PathBuf, PluginInfo)>) -> Vec<PluginInfo> {
    let mut picked: Vec<(bool, PluginInfo)> = Vec::new();
    let mut index_by_id: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for (path, info) in candidates {
        let canonical = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy() == info.name);
        match index_by_id.get(&info.id).copied() {
            // 已有规范目录，或新候选并不更规范 → 保留现有。
            Some(i) if picked[i].0 || !canonical => {}
            // 新候选是规范目录，替换非规范候选。
            Some(i) => {
                index_by_id.insert(info.id.clone(), i);
                picked[i] = (true, info);
            }
            None => {
                index_by_id.insert(info.id.clone(), picked.len());
                picked.push((canonical, info));
            }
        }
    }
    picked.into_iter().map(|(_, info)| info).collect()
}

/// 读取插件根目录 `hooks/hooks.json`（claude-code hooks 约定），解析为通用 hooks 配置。
///
/// 结构为 `{"hooks": { "PreToolUse": [...] }}`，与 settings.hooks 同构（command/http/prompt）。
/// 无该文件 / 解析失败 → 空配置（不影响插件正常加载）。
fn load_hooks_hooks_json(dir: &Path) -> ava_harness::hooks::HooksConfig {
    let path = dir.join("hooks").join("hooks.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|v| ava_harness::hooks::parse_hooks_from(&v))
        .unwrap_or_default()
}

/// 插件管理器。
pub struct PluginManager {
    pool: DbPool,
    /// 座位槽：请求期分区解析按座位（未绑定回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
    /// 全局插件目录（<data_dir>/plugins）。
    global_dir: PathBuf,
    /// 工作区根（<workspace>/.ava/plugins）。
    workspace: PathBuf,
}

impl PluginManager {
    /// 新建插件管理器。`data_dir` 为全局数据目录，`workspace` 为当前工作区根。
    pub fn new(data_dir: &Path, workspace: &Path) -> Self {
        let pool =
            crate::db::init_db(data_dir).unwrap_or_else(|e| panic!("初始化 user.db 失败: {e}"));
        Self {
            pool,
            seat: crate::seat::SeatSlot::new(),
            global_dir: paths::plugins_dir(data_dir),
            workspace: workspace.join(".ava").join("plugins"),
        }
    }

    /// 绑定座位槽（装配期注入；未绑定时各操作落公共根库）。
    pub fn with_seat(mut self, seat: Arc<crate::seat::SeatSlot>) -> Self {
        self.seat = seat;
        self
    }

    /// 所有插件目录，全局优先，再工作区。
    fn plugin_dirs(&self) -> Vec<PathBuf> {
        vec![self.global_dir.clone(), self.workspace.clone()]
    }

    /// 列出所有已安装插件（扫描文件系统 + 合并 DB 状态，仅 DB 有状态行者）。
    ///
    /// 广场数据源与安装目标同目录（内置插件由 ava-app 播种），文件存在 ≠ 已安装；
    /// 以 DB 状态行为准过滤，未安装的播种副本只出现在广场（`list_builtin`）。
    ///
    /// 按 id 去重：播种副本与安装产物可能并存（目录名 ≠ plugin.json `name` 的
    /// 历史形态），DB 以 id 为唯一状态键——同 id 仅保留一个，优先目录名与插件名
    /// 一致的规范安装目录。
    pub fn list(&self) -> Vec<PluginInfo> {
        let mut candidates: Vec<(PathBuf, PluginInfo)> = Vec::new();
        for dir in self.plugin_dirs() {
            let scope = if dir == self.global_dir {
                "global"
            } else {
                "workspace"
            };
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if let Some(info) = self.load_from_dir(&path, scope) {
                    if self.is_installed(&info.id) {
                        candidates.push((path, info));
                    }
                }
            }
        }
        dedup_by_id(candidates)
    }

    /// 单个插件详情。
    pub fn get(&self, id: &str) -> Option<PluginInfo> {
        self.list().into_iter().find(|p| p.id == id)
    }

    /// 从目录加载插件并合并 DB 状态（enabled / config / runtime）。
    fn load_from_dir(&self, dir: &Path, scope: &str) -> Option<PluginInfo> {
        let meta = load_metadata_from_dir(dir).ok()?;
        let components = scan_components(dir).unwrap_or_default();
        let enabled = self.db_enabled(&meta.id).unwrap_or(false);
        let runtime = self.runtime_info(&meta.id, enabled);
        Some(PluginInfo {
            id: meta.id.clone(),
            name: meta.name.clone(),
            version: meta.version.clone(),
            display_name: meta.display_name,
            description: meta.description,
            icon: meta.icon,
            author: meta.author,
            license: meta.license,
            homepage: meta.homepage,
            repository: meta.repository,
            keywords: meta.keywords,
            enabled,
            scope: scope.to_string(),
            components,
            runtime,
        })
    }

    /// 安装插件到指定作用域。`source_path` 为插件源目录，`scope` 为 global/workspace。
    ///
    /// 安装采用「临时目录暂存 + 原子 rename」的原子化流程：先把源复制到 scope 目录下的临时子目录，
    /// 校验 manifest 一致后再 rename 为目标目录，避免复制中途失败留下半成品。
    pub fn install(&self, source_path: &Path, scope: &str) -> Result<PluginInfo, String> {
        let meta = load_metadata_from_dir(source_path)?;
        // 插件 ID 校验：严格字符集，防路径遍历逃逸 scope 目录。
        super::model::validate_plugin_id(&meta.id)?;
        // 版本段校验：版本会用作目录路径段，限制字符集并防路径穿越。
        super::model::validate_plugin_version(&meta.version)?;
        // 重复安装拒绝：DB 已有状态行即视为已安装（幂等）。
        if self.is_installed(&meta.id) {
            return Err(format!(
                "plugin already installed: {} (uninstall it first to reinstall)",
                meta.id
            ));
        }
        let target_dir = match scope {
            "global" => self.global_dir.join(&meta.name),
            "workspace" => self.workspace.join(&meta.name),
            other => {
                return Err(format!(
                    "invalid scope: {other} (expected 'global' or 'workspace')"
                ))
            }
        };
        // 播种副本原地认领：广场源目录与安装目标重合（目录名 == 插件名，ava-app
        // 播种即此形态）时无需复制，源目录即安装产物，直接落 DB 状态行。
        let is_in_place = source_path == target_dir;
        if !is_in_place && source_path.parent() == target_dir.parent() {
            // 播种副本目录名 ≠ 插件名的认领（如目录 `academic-research`、插件名
            // `academic-research-plugin`）：同处一个插件目录，原子 rename 归一化
            // 目录名即可，**不能复制**——复制会留下同 id 的第二份目录，`list`
            // 两条都命中 DB 状态行，插件中心出现重复卡片。
            let parent = target_dir
                .parent()
                .ok_or("plugin scope dir has no parent")?;
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            if target_dir.exists() {
                let _ = fs::remove_dir_all(&target_dir);
            }
            fs::rename(source_path, &target_dir)
                .map_err(|e| format!("claim seed dir failed: {e}"))?;
        } else if !is_in_place {
            // 原子安装：复制到临时目录 → rename 为目标目录。
            let parent = target_dir
                .parent()
                .ok_or("plugin scope dir has no parent")?;
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let staging = parent.join(format!(".{}-staging-{}", meta.name, std::process::id()));
            let _ = fs::remove_dir_all(&staging);
            copy_dir_all(source_path, &staging)?;
            // rename 前再次确认暂存目录 manifest 可解析（防止复制不完整）。
            load_metadata_from_dir(&staging)?;
            if target_dir.exists() {
                // 先移除旧目录，再原子替换（避免 rename 到非空目录失败）。
                let _ = fs::remove_dir_all(&target_dir);
            }
            fs::rename(&staging, &target_dir).map_err(|e| {
                let _ = fs::remove_dir_all(&staging);
                format!("atomic install failed: {e}")
            })?;
        }
        let components = scan_components(&target_dir)?;
        let keywords = serde_json::to_string(&meta.keywords).unwrap_or_else(|_| "[]".into());
        let components_json = serde_json::to_string(&components).unwrap_or_else(|_| "{}".into());
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "INSERT INTO plugins (id, name, version, display_name, description, icon, author, license, homepage, repository, keywords, scope, enabled, install_path, components)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
             ON CONFLICT(id) DO UPDATE SET
               name=excluded.name, version=excluded.version, display_name=excluded.display_name,
               description=excluded.description, icon=excluded.icon, scope=excluded.scope,
               install_path=excluded.install_path, components=excluded.components",
            params![
                meta.id,
                meta.name,
                meta.version,
                meta.display_name,
                meta.description,
                meta.icon,
                meta.author.as_ref().and_then(|a| a.name.clone()),
                meta.license,
                meta.homepage,
                meta.repository,
                keywords,
                scope,
                0i64,
                target_dir.to_string_lossy().to_string(),
                components_json,
            ],
        )
        .map_err(|e| e.to_string())?;
        self.load_from_dir(&target_dir, scope)
            .ok_or_else(|| "插件安装后加载失败".to_string())
    }

    /// 启用 / 禁用插件。
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "UPDATE plugins SET enabled = ?1 WHERE id = ?2",
            params![enabled as i64, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 卸载插件（删除 DB 记录 + 文件目录）。
    pub fn uninstall(&self, id: &str) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        let info = self
            .get(id)
            .ok_or_else(|| format!("plugin not found: {id}"))?;
        let install_path = info_install_path(&conn, id);
        conn.execute("DELETE FROM plugins WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        if let Some(path) = install_path {
            let _ = fs::remove_dir_all(path);
        } else if let Some(dir) = self.find_plugin_dir(&info.name) {
            let _ = fs::remove_dir_all(dir);
        }
        Ok(())
    }

    /// 收集所有已启用插件的技能目录，供并入 `SkillLoader` 扫描范围。
    ///
    /// 目录 = 插件根 + 技能声明路径的父目录（Ava 形态默认 `skills/`，Codex 形态
    /// 支持 manifest 自定义路径）。仅收集实际存在的目录并去重。
    pub fn enabled_plugin_skill_dirs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for info in self.list() {
            if !info.enabled {
                continue;
            }
            let Some(dir) = self.find_plugin_dir(&info.name) else {
                continue;
            };
            for skill in &info.components.skills {
                let Some(parent) = std::path::Path::new(&skill.path).parent() else {
                    continue;
                };
                let root = dir.join(parent);
                if root.is_dir() && !out.contains(&root) {
                    out.push(root);
                }
            }
        }
        out
    }

    /// 插件 mention 上下文（供会话 mention 注入使用）。
    ///
    /// 返回启用的插件的目录路径、文档路径（若存在）以及技能 / MCP 服务器 /
    /// Agent / 资源组件清单。插件未安装或未启用时返回 `None`。
    pub fn context_for(&self, id: &str) -> Option<crate::plugins::PluginContext> {
        let info = self.get(id)?;
        if !info.enabled {
            return None;
        }
        let dir = self.find_plugin_dir(&info.name)?;
        let doc_path = resolve_plugin_document_path(&dir).ok();
        Some(crate::plugins::PluginContext {
            id: info.id.clone(),
            name: info
                .display_name
                .clone()
                .unwrap_or_else(|| info.name.clone()),
            path: dir,
            doc_path,
            skills: info.components.skills.clone(),
            mcp_servers: info.components.mcp_servers.clone(),
            agents: info.components.agents.clone(),
            resources: info.components.resources,
        })
    }

    /// 收集所有已启用插件的 MCP 服务器，转换为可注入主注册表的 `MCPServerDef`。
    ///
    /// 插件 MCP 与全局/工作区 MCP 走同一装配管线（`MCPToolProvider`），命名以
    /// `plugin_{plugin_name}_{server_name}` 前缀规避冲突（见 `plugin_mcp_runtime_name`）。
    /// 失败的插件 MCP 服务器被跳过（单服务器失败隔离），不影响其他工具装配。
    ///
    /// **安全策略门控**：应用用户配置的 per-server 策略（`mcp_policies`，见
    /// [`PluginMcpPolicy`]），只收紧不放宽——策略禁用的 server 不装配，工具白/黑名单
    /// 过滤暴露的工具。
    pub fn enabled_plugin_mcp_servers(&self) -> Vec<ava_harness::mcp::MCPServerDef> {
        let mut out: Vec<ava_harness::mcp::MCPServerDef> = Vec::new();
        for info in self.list() {
            if !info.enabled {
                continue;
            }
            let policies = self.mcp_policies(&info.id);
            let Some(plugin_dir) = self.find_plugin_dir(&info.name) else {
                continue;
            };
            for mcp in &info.components.mcp_servers {
                let mut def = match plugin_mcp_to_server_def(&info.name, &plugin_dir, mcp) {
                    Some(def) => def,
                    None => continue,
                };
                // 应用安全策略门控；策略禁用则跳过该 server。
                if let Some(policy) = policies.get(&mcp.name) {
                    if !policy.apply_to(&mut def) {
                        continue;
                    }
                }
                out.push(def);
            }
        }
        out
    }

    /// 按 server 名解析已启用插件 MCP server 的 `MCPServerDef`。
    ///
    /// `server` 可为插件 `mcp.json` 的逻辑 server 名，或运行时命名
    /// `plugin_{plugin_name}_{server_name}`（与 [`Self::enabled_plugin_mcp_servers`]
    /// 装配的 def.name 一致）。应用到该插件 MCP server 的用户策略门控
    /// （与工具装配同源）；未找到 / 被策略禁用 → `None`。
    pub fn enabled_plugin_mcp_def_for(
        &self,
        server: &str,
    ) -> Option<ava_harness::mcp::MCPServerDef> {
        for info in self.list() {
            if !info.enabled {
                continue;
            }
            let policies = self.mcp_policies(&info.id);
            let Some(mcp) = info
                .components
                .mcp_servers
                .iter()
                .find(|m| m.name == server || m.runtime_server_name == server)
            else {
                // 该插件没有目标 server，继续尝试下一个插件（`?` 会提前终止整个遍历）。
                continue;
            };
            let Some(plugin_dir) = self.find_plugin_dir(&info.name) else {
                continue;
            };
            let Some(mut def) = plugin_mcp_to_server_def(&info.name, &plugin_dir, mcp) else {
                continue;
            };
            if let Some(policy) = policies.get(&mcp.name) {
                if !policy.apply_to(&mut def) {
                    return None;
                }
            }
            return Some(def);
        }
        None
    }

    /// 收集已启用插件的 `hooks/hooks.json`（claude-code hooks 约定）通用 hooks，跨插件合并。
    ///
    /// 解析插件 `hooks/hooks.json` 中的 command / http / prompt / mcp_tool 生命周期钩子，
    /// 供 `HookRunner` 与其他 settings 来源一并执行。
    pub fn enabled_hooks_config(&self) -> ava_harness::hooks::HooksConfig {
        let mut configs: Vec<ava_harness::hooks::HooksConfig> = Vec::new();
        for info in self.list() {
            if !info.enabled {
                continue;
            }
            let Some(dir) = self.find_plugin_dir(&info.name) else {
                continue;
            };
            configs.push(load_hooks_hooks_json(&dir));
        }
        ava_harness::hooks::merge_configs(configs)
    }

    /// 读取插件的 MCP server 安全策略（`plugin_configs` 中 `mcp_policies` 键）。
    ///
    /// 返回 `server_name -> PluginMcpPolicy` 映射；未配置时为全默认（全部启用）。
    fn mcp_policies(
        &self,
        id: &str,
    ) -> std::collections::HashMap<String, super::model::PluginMcpPolicy> {
        let config = self.get_config(id);
        let Some(map) = config.get("mcp_policies").and_then(|v| v.as_object()) else {
            return std::collections::HashMap::new();
        };
        let mut out = std::collections::HashMap::new();
        for (server, value) in map {
            if let Ok(policy) =
                serde_json::from_value::<super::model::PluginMcpPolicy>(value.clone())
            {
                out.insert(server.clone(), policy);
            }
        }
        out
    }

    /// 读取插件文档（PLUGIN.md / README.md）内容。
    pub fn read_document(&self, id: &str) -> Option<String> {
        let info = self.get(id)?;
        let dir = self.find_plugin_dir(&info.name)?;
        let path = resolve_plugin_document_path(&dir).ok()?;
        fs::read_to_string(path).ok()
    }

    /// 读取插件配置（JSON 对象）。
    pub fn get_config(&self, id: &str) -> Value {
        let conn = match self.pool.get_seated(&self.seat) {
            Ok(c) => c,
            Err(_) => return serde_json::json!({}),
        };
        let mut stmt =
            match conn.prepare("SELECT key, value FROM plugin_configs WHERE plugin_id = ?1") {
                Ok(s) => s,
                Err(_) => return serde_json::json!({}),
            };
        let rows = stmt
            .query_map(params![id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .ok();
        let mut out = serde_json::Map::new();
        if let Some(rows) = rows {
            for row in rows.flatten() {
                let (k, v) = row;
                if let Ok(val) = serde_json::from_str::<Value>(&v) {
                    out.insert(k, val);
                } else {
                    out.insert(k, Value::String(v));
                }
            }
        }
        Value::Object(out)
    }

    /// 保存插件配置（JSON 对象，扁平键值）。
    pub fn set_config(&self, id: &str, config: Value) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "DELETE FROM plugin_configs WHERE plugin_id = ?1",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        if let Value::Object(map) = config {
            for (k, v) in map {
                let val = serde_json::to_string(&v).unwrap_or_else(|_| "null".into());
                conn.execute(
                    "INSERT INTO plugin_configs (plugin_id, key, value) VALUES (?1,?2,?3)",
                    params![id, k, val],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// 内置插件广场数据源：全局用户目录 + 工作区 `.ava/plugins`。
    fn builtin_dirs(&self) -> Vec<PathBuf> {
        vec![self.global_dir.clone(), self.workspace.clone()]
    }

    /// 在广场数据源中按插件名（plugin.json `name`）定位插件目录。
    ///
    /// 数据源为用户数据目录与工作区中的插件副本（内置插件由 ava-app 启动时复制到
    /// 用户数据目录，无需内置标记区分——目录下即内置 + 用户自有的统一集合）。
    /// 注意：目录名与插件名可不同（如目录 `code-review`、插件名 `code-review-plugin`），
    /// 故按 `plugin.json` 的 `name` 字段匹配，保证与 `list_builtin` 返回的 name 一致。
    fn find_builtin_dir(&self, name: &str) -> Option<PathBuf> {
        for dir in self.builtin_dirs() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Ok(meta) = load_metadata_from_dir(&path) else {
                    continue;
                };
                if meta.name == name {
                    return Some(path);
                }
            }
        }
        None
    }

    /// 内置插件列表（广场展示）。
    ///
    /// 数据源为全局用户数据目录与工作区 `.ava/plugins` 中的插件副本。
    /// 同 id 目录按 [`dedup_by_id`] 去重（播种副本与安装产物可能并存）。
    pub fn list_builtin(&self) -> Vec<PluginInfo> {
        let mut candidates: Vec<(PathBuf, PluginInfo)> = Vec::new();
        for dir in self.builtin_dirs() {
            let scope = if dir == self.global_dir {
                "global"
            } else {
                "workspace"
            };
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if let Some(info) = self.load_from_dir(&path, scope) {
                    candidates.push((path, info));
                }
            }
        }
        dedup_by_id(candidates)
    }

    /// 安装内置插件到指定作用域（从广场数据源副本复制到目标 scope）。
    pub fn install_builtin(&self, name: &str, scope: &str) -> Result<PluginInfo, String> {
        let src = self
            .find_builtin_dir(name)
            .ok_or_else(|| format!("builtin plugin not found: {name}"))?;
        self.install(&src, scope)
    }

    /// 插件是否已注册安装（DB 存在状态行）。
    ///
    /// 广场数据源与安装目标同目录（内置插件由 ava-app 播种到 `<data_dir>/plugins`），
    /// 文件存在 ≠ 已安装；以 DB 行为准（`install` 写入后才算已装）。
    pub fn is_installed(&self, id: &str) -> bool {
        self.db_enabled(id).is_some()
    }

    fn db_enabled(&self, id: &str) -> Option<bool> {
        let conn = self.pool.get_seated(&self.seat).ok()?;
        conn.query_row(
            "SELECT enabled FROM plugins WHERE id = ?1",
            params![id],
            |row| row.get::<_, i64>(0),
        )
        .ok()
        .map(|v| v != 0)
    }

    fn runtime_info(&self, _id: &str, enabled: bool) -> PluginRuntimeInfo {
        let state = if enabled { "enabled" } else { "disabled" };
        PluginRuntimeInfo {
            state: state.to_string(),
            error: None,
            mcp_servers: Vec::new(),
        }
    }

    fn find_plugin_dir(&self, name: &str) -> Option<PathBuf> {
        for dir in self.plugin_dirs() {
            let candidate = dir.join(name);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
        None
    }
}

fn info_install_path(conn: &rusqlite::Connection, id: &str) -> Option<PathBuf> {
    conn.query_row(
        "SELECT install_path FROM plugins WHERE id = ?1",
        params![id],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .map(PathBuf::from)
}

/// 把插件的 MCP 组件转换为 `MCPServerDef`（命名用 runtime_server_name 规避冲突）。
///
/// 仅支持 stdio（command + args）与 http（url）两类传输；其余传输类型返回 `None` 跳过。
/// `./` 前缀的 command/args 相对路径按插件根目录解析为绝对路径（同 Codex 插件
/// 捆绑 server 的 `${plugin_root}` 语义，防穿越规则同 [`super::scan::resolve_manifest_path`]）。
fn plugin_mcp_to_server_def(
    plugin_name: &str,
    plugin_dir: &Path,
    mcp: &PluginMcpComponent,
) -> Option<ava_harness::mcp::MCPServerDef> {
    let runtime_name = if mcp.runtime_server_name.is_empty() {
        super::scan::plugin_mcp_runtime_name(plugin_name, &mcp.name)
    } else {
        mcp.runtime_server_name.clone()
    };
    match mcp.transport.as_str() {
        "stdio" => Some(ava_harness::mcp::MCPServerDef {
            name: runtime_name,
            transport: "stdio".into(),
            command: mcp
                .command
                .as_ref()
                .map(|c| resolve_plugin_relative(plugin_dir, c)),
            args: mcp
                .args
                .iter()
                .map(|a| resolve_plugin_relative(plugin_dir, a))
                .collect(),
            env: Default::default(),
            cwd: None,
            url: None,
            headers: Default::default(),
            enabled: true,
            include_tools: None,
            exclude_tools: None,
        }),
        "http" | "sse" | "streamable_http" | "remote" => Some(ava_harness::mcp::MCPServerDef {
            name: runtime_name,
            transport: "http".into(),
            command: None,
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            url: mcp_url(mcp),
            headers: Default::default(),
            enabled: true,
            include_tools: None,
            exclude_tools: None,
        }),
        _ => None,
    }
}

/// 从插件 MCP 组件提取 HTTP URL（组件无 url 字段时回退为 command 字段）。
fn mcp_url(mcp: &PluginMcpComponent) -> Option<String> {
    mcp.command.clone()
}

/// 解析插件 MCP 配置中的 `./` 前缀相对路径（相对插件根目录 → 绝对路径）。
fn resolve_plugin_relative(plugin_dir: &Path, value: &str) -> String {
    let trimmed = value.trim();
    let Some(rel) = trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix(".\\"))
    else {
        return value.to_string();
    };
    // 统一分隔符为平台原生（Windows 下 `./a/b` 若不归一会产生混合分隔符）。
    let native = if std::path::MAIN_SEPARATOR == '/' {
        rel.to_string()
    } else {
        rel.replace('/', std::path::MAIN_SEPARATOR_STR)
    };
    plugin_dir.join(native).to_string_lossy().into_owned()
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
