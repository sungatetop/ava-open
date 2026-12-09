//! Skills 管理端点（封装 `ava-skills::SkillStore` 与 `SkillLoader`）。
//!
//! 提供技能目录、CRUD、scope、启用/禁用 的 HTTP 端点，供 ava-app 前端使用。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use ava_harness::skills::manager::{SkillScope, SkillStore};
use ava_harness::skills::SkillLoader;

use crate::utils::paths;

/// Skills 管理器：组合 SkillStore（CRUD/scope/enable）与 SkillLoader（发现/目录）。
pub struct SkillsManager {
    store: SkillStore,
    /// 目录扫描器（写操作后需 rescan 保持新鲜）。
    loader: Arc<Mutex<SkillLoader>>,
    /// 全局技能目录。
    global_dir: PathBuf,
    /// 当前工作空间（跟随激活工作区：`set_active_workspace` 时经
    /// [`Self::set_workspace`] 同步，project scope 落盘随之切换）。
    workspace: Arc<RwLock<PathBuf>>,
    /// 启用插件贡献的技能目录（随插件启停/安装/卸载同步，见 [`Self::set_plugin_dirs`]）。
    plugin_dirs: Mutex<Vec<PathBuf>>,
}

impl SkillsManager {
    pub fn new(data_dir: &std::path::Path, workspace: &std::path::Path) -> Self {
        let global_dir = paths::skills_dir(data_dir);
        let settings_path = data_dir.join("skills-settings.json");
        let manager = Self {
            store: SkillStore::new(global_dir.clone(), settings_path),
            loader: Arc::new(Mutex::new(SkillLoader::new(Vec::new()))),
            global_dir,
            workspace: Arc::new(RwLock::new(workspace.to_path_buf())),
            plugin_dirs: Mutex::new(Vec::new()),
        };
        // 基础扫描集合：全局 + 工作区（`.ava/skills` 原生与 `.agents/skills`
        // Codex 约定）。后扫者优先：同名冲突时 .ava > .agents > 全局。
        manager.sync_loader_dirs(Vec::new());
        manager
    }

    /// 工作区 `.agents/skills` 目录（Codex 等跨工具的仓库技能约定位置）。
    fn agents_dir(&self) -> PathBuf {
        self.workspace
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .join(".agents")
            .join("skills")
    }

    /// 跟随激活工作区切换（`set_active_workspace` 时调用）：更新工作空间根并
    /// 重建 loader 扫描集合，保证 project scope 技能落盘/发现与前端展示一致。
    pub fn set_workspace(&self, workspace: &std::path::Path) {
        *self
            .workspace
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = workspace.to_path_buf();
        self.rescan_with_plugin_dirs();
    }

    /// 当前工作空间根（跟随激活工作区）。
    fn workspace_root(&self) -> PathBuf {
        self.workspace
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 项目 scope 技能落盘目录（`<workspace>/.ava/skills`）。
    fn project_base(&self) -> PathBuf {
        self.workspace_root().join(".ava").join("skills")
    }

    /// 以当前 plugin_dirs + 工作区根重建 loader 扫描集合（`set_dirs` 全量重扫）。
    fn rescan_with_plugin_dirs(&self) {
        let plugin_dirs = self
            .plugin_dirs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.sync_loader_dirs(plugin_dirs);
    }

    /// 重建 loader 扫描集合并全量重扫。
    ///
    /// 扫描集合 = 插件技能目录（排前）+ 基础目录（全局 → `.agents/skills` →
    /// `.ava/skills`）。`SkillLoader` 后插入者覆盖同名项：基础技能优先于插件、
    /// 原生 `.ava` 优先于跨工具约定的 `.agents`、项目级优先于全局。
    fn sync_loader_dirs(&self, plugin_dirs: Vec<PathBuf>) {
        if let Ok(mut loader) = self.loader.lock() {
            let mut dirs = plugin_dirs;
            dirs.push(self.global_dir.clone());
            dirs.push(self.agents_dir());
            dirs.push(self.project_base());
            loader.set_dirs(dirs);
        }
    }

    /// 返回内部技能加载器（供工具注册表注入 `Skill` 工具）。
    pub fn loader(&self) -> Arc<Mutex<SkillLoader>> {
        Arc::clone(&self.loader)
    }

    /// 聚合所有已启用技能 frontmatter `hooks:` 块为一份合并配置。
    ///
    /// 会话 hooks 运行时来源之一（见 `SessionService::hook_runner_for`）：禁用技能的
    /// hooks 不生效，与目录注入 / `Skill` 工具 allow_gate 的实时门控语义一致。
    pub fn hooks_config(&self) -> ava_harness::hooks::HooksConfig {
        let disabled = self.store.disabled_names();
        let Ok(loader) = self.loader.lock() else {
            return ava_harness::hooks::HooksConfig::default();
        };
        ava_harness::hooks::merge_configs(
            loader
                .names()
                .into_iter()
                .filter(|n| !disabled.contains(n))
                .filter_map(|n| loader.get(&n).map(|s| s.hooks.clone())),
        )
    }

    /// 同步插件技能目录（插件启停 / 安装 / 卸载后调用）。
    ///
    /// 插件技能并入后自动进入技能目录（系统提示词分节）与 `Skill` 工具，并同样
    /// 受 skills-settings.json 启停门控；同名冲突时基础技能优先（见
    /// [`Self::sync_loader_dirs`]）。
    pub fn set_plugin_dirs(&self, plugin_dirs: Vec<PathBuf>) {
        if let Ok(mut guard) = self.plugin_dirs.lock() {
            *guard = plugin_dirs.clone();
        }
        self.sync_loader_dirs(plugin_dirs);
    }

    /// 技能门控：返回「当前允许调用的技能名集合」（catalog 全部 − 已禁用）。
    ///
    /// 每次调用实时咨询 `SkillStore::disabled_names`，使 Settings 的禁用立即生效，
    /// 对齐 `AllowGate` 的「实时门控」语义（禁用即不可调用）。
    pub fn allow_gate(&self) -> ava_harness::skills::tool::AllowGate {
        let store = self.store.clone();
        let loader = Arc::clone(&self.loader);
        Some(Arc::new(move || {
            let disabled = store.disabled_names();
            let allowed: std::collections::HashSet<String> = loader
                .lock()
                .map(|l| {
                    l.catalog()
                        .into_iter()
                        .map(|e| e.name)
                        .filter(|n| !disabled.contains(n))
                        .collect()
                })
                .unwrap_or_default();
            allowed
        }))
    }

    /// 技能目录（name + description + scope + enabled + origin）。
    pub fn list(&self) -> Vec<serde_json::Value> {
        let disabled = self.store.disabled_names();
        let loader = self
            .loader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out: Vec<serde_json::Value> = loader
            .catalog()
            .into_iter()
            .map(|e| {
                let scope = self.scope_of(&e.name);
                serde_json::json!({
                    "name": e.name,
                    "description": e.description,
                    "scope": scope,
                    "enabled": !disabled.contains(&e.name),
                    "origin": self.origin_of(&e.name),
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        });
        out
    }

    /// 单个技能完整内容。
    pub fn get(&self, name: &str) -> Option<serde_json::Value> {
        let loader = self
            .loader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let skill = loader.get(name)?;
        let disabled = self.store.disabled_names();
        Some(serde_json::json!({
            "name": skill.name,
            "description": skill.description,
            "instructions": skill.instructions,
            "scope": self.scope_of(&skill.name),
            "enabled": !disabled.contains(&skill.name),
            "origin": self.origin_of(&skill.name),
        }))
    }

    /// SKILL.md 路径（项目级 `.ava` / `.agents` 优先，其次全局，最后插件目录）。
    fn skill_file(&self, name: &str) -> Option<PathBuf> {
        let project = self.project_base().join(name).join("SKILL.md");
        if project.is_file() {
            return Some(project);
        }
        let agents = self.agents_dir().join(name).join("SKILL.md");
        if agents.is_file() {
            return Some(agents);
        }
        let global = self.global_dir.join(name).join("SKILL.md");
        if global.is_file() {
            return Some(global);
        }
        let plugin_dirs = self.plugin_dirs.lock().ok()?;
        plugin_dirs
            .iter()
            .map(|dir| dir.join(name).join("SKILL.md"))
            .find(|p| p.is_file())
    }

    /// 学习产物标识（frontmatter `origin: skill-learning` → Some("skill-learning")）。
    fn origin_of(&self, name: &str) -> Option<&'static str> {
        let path = self.skill_file(name)?;
        let content = std::fs::read_to_string(path).ok()?;
        ava_skill_learning::is_skill_learning_generated(&content).then_some("skill-learning")
    }

    fn scope_of(&self, name: &str) -> &'static str {
        // 项目级含 `.ava/skills`（原生）与 `.agents/skills`（Codex 约定）两处。
        if self.project_base().join(name).join("SKILL.md").is_file()
            || self.agents_dir().join(name).join("SKILL.md").is_file()
        {
            "project"
        } else if self.global_dir.join(name).join("SKILL.md").is_file() {
            "global"
        } else {
            "plugin"
        }
    }

    pub fn create(
        &self,
        name: &str,
        description: &str,
        instructions: &str,
        scope: &str,
    ) -> Result<serde_json::Value, String> {
        let scope = parse_scope(scope)?;
        let workspace = self.workspace_root();
        let (_, scope) =
            self.store
                .create(name, description, instructions, scope, Some(&workspace))?;
        self.rescan();
        Ok(serde_json::json!({ "ok": true, "scope": scope.as_str() }))
    }

    pub fn update(
        &self,
        name: &str,
        description: Option<&str>,
        instructions: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let workspace = self.workspace_root();
        self.store
            .update(name, description, instructions, Some(&workspace))?;
        self.rescan();
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn delete(&self, name: &str) -> Result<serde_json::Value, String> {
        let workspace = self.workspace_root();
        self.store.delete(name, Some(&workspace))?;
        self.rescan();
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<serde_json::Value, String> {
        self.store.set_enabled(name, enabled)?;
        Ok(serde_json::json!({ "ok": true, "name": name, "enabled": enabled }))
    }

    /// 列出广场技能（含未安装状态）。
    ///
    /// 数据源为**全局用户数据目录 + 工作区 `.ava/skills`** 中的技能（内置副本由
    /// ava-app 启动时复制到用户数据目录，无需内置标记区分——目录下即内置 + 用户
    /// 自有的统一集合）。不再直接读取程序资源目录。
    ///
    /// 返回结构对齐 SkillHub（skillhub.cn）的 skill 对象字段命名（见
    /// `docs/ava-app/references/skillhub-api-research.md`）：`slug` 为稳定安装键
    /// （= 目录名），`displayName`/`summary` 为展示字段；`source: "local"`、
    /// `namespace: null` 标记本地源条目，远端接入（community/enterprise）时同一
    /// 模型可直接承载 `@ns/slug` 坐标与 `labels`/`stats` 等扩展字段。
    pub fn list_square(&self) -> Vec<serde_json::Value> {
        let disabled = self.store.disabled_names();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for dir in [self.global_dir.clone(), self.project_base()] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let md = path.join("SKILL.md");
                if !md.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !seen.insert(name.to_string()) {
                    continue;
                }
                let meta = read_square_meta(&md);
                let summary = meta
                    .description
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let display_name = if meta.name.is_empty() {
                    name.to_string()
                } else {
                    meta.name
                };
                out.push(serde_json::json!({
                    "slug": name,
                    "name": name,
                    "displayName": display_name,
                    "summary": summary,
                    "description": meta.description,
                    "version": meta.version,
                    "author": meta.author,
                    "category": json_opt(&meta.category),
                    "iconUrl": json_opt(&meta.icon),
                    "license": json_opt(&meta.license),
                    "source": "local",
                    "namespace": serde_json::Value::Null,
                    "updatedAt": updated_at_ms(&md),
                    "installed": true,
                    "enabled": !disabled.contains(name),
                }));
            }
        }
        out.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        });
        out
    }

    /// 安装广场技能到指定 scope（从全局/工作区数据源复制到目标 scope，自动启用）。
    pub fn install_square(&self, name: &str, scope: &str) -> Result<serde_json::Value, String> {
        let scope = parse_scope(scope)?;
        let name = SkillStore::validate_name(name)?;
        let workspace = self.workspace_root();
        let src = [
            self.global_dir.join(&name),
            workspace.join(".ava").join("skills").join(&name),
        ]
        .into_iter()
        .find(|d| d.join("SKILL.md").is_file())
        .ok_or_else(|| format!("Unknown skill in square: {name}"))?;
        let base = match scope {
            SkillScope::Global => self.global_dir.clone(),
            SkillScope::Project => self.project_base(),
        };
        let dest = base.join(&name);
        if dest.join("SKILL.md").is_file() {
            return Err(format!(
                "A skill named '{name}' already exists in that scope."
            ));
        }
        let _ = std::fs::create_dir_all(&base);
        copy_dir(&src, &dest).map_err(|e| format!("failed to install skill: {e}"))?;
        self.set_enabled(&name, true)?;
        self.rescan();
        Ok(serde_json::json!({ "ok": true, "name": name, "scope": scope.as_str() }))
    }

    /// 从本地上传的技能包导入技能（agentskills 规范打包：`.zip` / `.skill`）。
    ///
    /// 解包与规范校验见 [`ava_harness::skills::extract_skill_zip`]；`SKILL.md` 位于归档根
    /// 或单一顶层目录，frontmatter `name` / `description` 必填。导入即启用。
    pub fn import_archive(&self, bytes: &[u8], scope: &str) -> Result<serde_json::Value, String> {
        let scope = parse_scope(scope)?;
        let work_dir = std::env::temp_dir().join(format!(
            "ava_skill_import_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&work_dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
        let imported = match ava_harness::skills::extract_skill_zip(bytes, &work_dir) {
            Ok(imported) => imported,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&work_dir);
                return Err(e);
            }
        };
        // 双重校验：extract 已按 agentskills 规范校验，此处兜底防路径逃逸。
        let name = match SkillStore::validate_name(&imported.name) {
            Ok(name) => name,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&work_dir);
                return Err(e);
            }
        };
        let base = match scope {
            SkillScope::Global => self.global_dir.clone(),
            SkillScope::Project => self.project_base(),
        };
        let dest = base.join(&name);
        if dest.join("SKILL.md").is_file() {
            let _ = std::fs::remove_dir_all(&work_dir);
            return Err(format!(
                "A skill named '{name}' already exists in that scope."
            ));
        }
        let result = (|| -> Result<(), String> {
            std::fs::create_dir_all(&base).map_err(|e| format!("创建目录失败：{e}"))?;
            copy_dir(&imported.dir, &dest).map_err(|e| format!("failed to install skill: {e}"))?;
            self.set_enabled(&name, true)?;
            self.rescan();
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&work_dir);
        result?;
        Ok(serde_json::json!({ "ok": true, "name": name, "scope": scope.as_str() }))
    }

    fn rescan(&self) {
        if let Ok(mut loader) = self.loader.lock() {
            loader.rescan();
        }
    }
}

/// 广场技能 SKILL.md frontmatter 元信息（字段命名对齐 SkillHub skill 对象）。
#[derive(Default)]
struct SquareMeta {
    /// frontmatter `name`（displayName 语义，可中文；缺省回退目录名）。
    name: String,
    description: String,
    version: String,
    author: String,
    category: String,
    icon: String,
    license: String,
}

/// 读取广场技能 SKILL.md 的 frontmatter 元信息。
fn read_square_meta(md: &std::path::Path) -> SquareMeta {
    let text = std::fs::read_to_string(md).unwrap_or_default();
    let mut meta = SquareMeta::default();
    let body = text.strip_prefix("---").unwrap_or(&text);
    if let Some(yaml) = body.split_once("---").map(|(y, _)| y) {
        for line in yaml.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let v = v.trim().trim_matches('"').to_string();
                match k.trim() {
                    "name" => meta.name = v,
                    "description" => meta.description = v,
                    "version" => meta.version = v,
                    "author" => meta.author = v,
                    "category" => meta.category = v,
                    "icon" => meta.icon = v,
                    "license" => meta.license = v,
                    _ => {}
                }
            }
        }
    }
    meta
}

/// 非空字符串 → JSON 字符串，空串 → null（可选字段的落盘语义）。
fn json_opt(value: &str) -> serde_json::Value {
    if value.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(value.to_string())
    }
}

/// SKILL.md 修改时间（Unix 毫秒；不可得时为 0）。
fn updated_at_ms(md: &std::path::Path) -> u64 {
    std::fs::metadata(md)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 递归复制目录（保留目录结构）。
fn copy_dir(src: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn parse_scope(scope: &str) -> Result<SkillScope, String> {
    match scope {
        "global" => Ok(SkillScope::Global),
        "project" => Ok(SkillScope::Project),
        _ => Err(format!(
            "invalid scope: {scope} (expected 'global' or 'project')"
        )),
    }
}

#[cfg(test)]
#[path = "skills_tests.rs"]
mod tests;
