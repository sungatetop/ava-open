//! `manager` — 技能管理（发现/扫描 + CRUD/scope/启停）。
//!
//! 两个职责：
//! - [`SkillLoader`]：只读的**发现/扫描**——遍历 skill 目录、维护 name→Skill 映射、
//!   提供目录（渐进式披露）。`Skill` 工具在 miss 时重扫，使会话期间新建的技能可加载。
//! - [`SkillStore`]：**CRUD + scope + enable/disable**——在项目级/用户级 scope 间
//!   增删改查、移动、启用/禁用。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::skills::model::{Skill, SkillEntry, parse_skill};

/// 只读技能发现器。
///
/// 带快照缓存：以 `(dir, max_mtime)` 指纹记录每次扫描结果，`rescan` 时若某目录
/// 的指纹未变化则跳过全量重扫（快照缓存，避免重复 IO）。
pub struct SkillLoader {
    dirs: Vec<PathBuf>,
    skills: HashMap<String, Skill>,
    /// 目录 → 指纹（记录该目录下所有 SKILL.md 的最大 mtime + 子目录数）。
    fingerprints: HashMap<PathBuf, (u64, usize)>,
}

impl SkillLoader {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        let mut loader = Self { dirs, skills: HashMap::new(), fingerprints: HashMap::new() };
        loader.rescan();
        loader
    }

    /// 重新扫描所有目录。`Skill` 工具在未命中时调用，以拾取会话期间新建的技能。
    ///
    /// 基于指纹的增量扫描：目录指纹（最大 mtime + 子目录数）未变化时跳过该目录，
    /// 避免每次全量重扫磁盘。
    pub fn rescan(&mut self) {
        let dirs = self.dirs.clone();
        for dir in &dirs {
            self.discover(dir);
        }
        // 清理已不存在的目录指纹。
        self.fingerprints.retain(|dir, _| dir.is_dir());
    }

    fn discover(&mut self, dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        // 计算目录指纹：子目录数 + 所有 SKILL.md 的最大 mtime。
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut subdirs = 0usize;
        let mut max_mtime = 0u64;
        let mut skill_dirs: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            let skill_dir = entry.path();
            if !skill_dir.is_dir() {
                continue;
            }
            subdirs += 1;
            let md = skill_dir.join("SKILL.md");
            if md.is_file() {
                if let Ok(meta) = std::fs::metadata(&md) {
                    if let Ok(modified) = meta.modified() {
                        if let Ok(secs) = modified.duration_since(std::time::UNIX_EPOCH) {
                            max_mtime = max_mtime.max(secs.as_secs());
                        }
                    }
                }
                skill_dirs.push(skill_dir);
            }
        }
        let fingerprint = (max_mtime, subdirs);
        // 指纹未变 → 跳过（快照缓存命中）。
        if self.fingerprints.get(dir) == Some(&fingerprint) {
            return;
        }
        self.fingerprints.insert(dir.to_path_buf(), fingerprint);
        // 指纹变化 → 全量重扫该目录：先移除该目录下已失效的技能，再重新插入。
        let dir_str = dir.to_string_lossy().to_string();
        self.skills.retain(|_, s| !s.path.starts_with(&dir_str));
        for skill_dir in skill_dirs {
            let md = skill_dir.join("SKILL.md");
            if let Some(skill) = parse_skill(&md) {
                self.skills.insert(skill.name.clone(), skill);
            }
        }
    }

    /// 替换扫描目录集合并全量重扫（用于插件启停等目录集合变更）。
    ///
    /// 与 `rescan` 的增量指纹不同：目录集合本身变化时旧目录的技能需要整体失效，
    /// 故清空缓存后按新集合全量重建。
    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.dirs = dirs;
        self.skills.clear();
        self.fingerprints.clear();
        self.rescan();
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.skills.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
    }

    /// 目录（name + description），供注入系统提示。
    pub fn catalog(&self) -> Vec<SkillEntry> {
        let mut entries: Vec<SkillEntry> = self
            .skills
            .values()
            .map(|s| SkillEntry { name: s.name.clone(), description: s.description.clone() })
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    /// 构建检索索引：由当前技能集生成带字段加权
    /// TF-IDF 的索引条目。按名字排序保证条目顺序确定（并列得分时结果确定）；
    /// 每次调用重建（纯内存 <1ms，确定性优先，不做索引缓存）。
    pub fn search_index(&self) -> Vec<crate::skills::search::SkillIndexEntry> {
        let mut refs: Vec<&Skill> = self.skills.values().collect();
        refs.sort_by(|a, b| a.name.cmp(&b.name));
        crate::skills::search::build_skill_index(&refs)
    }
}

/// 技能 scope（用户级 / 项目级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillScope {
    Global,
    Project,
}

impl SkillScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            SkillScope::Global => "global",
            SkillScope::Project => "project",
        }
    }
}

/// 技能 CRUD + scope + enable/disable。
#[derive(Clone)]
pub struct SkillStore {
    global_dir: PathBuf,
    /// 启用/禁用状态（个人设置，存活于重启）。
    settings_path: PathBuf,
}

impl SkillStore {
    pub fn new(global_dir: PathBuf, settings_path: PathBuf) -> Self {
        Self { global_dir, settings_path }
    }

    /// 项目级 skill 目录（新建/安装的目标目录）。
    pub fn project_dir(&self, workspace: &Path) -> PathBuf {
        workspace.join(".ava").join("skills")
    }

    /// 项目级 skill 目录候选（按优先级）：`.ava/skills`（原生）→
    /// `.agents/skills`（跨工具通用约定，仓库自带技能同样可被发现）。
    pub fn project_dirs(&self, workspace: &Path) -> Vec<PathBuf> {
        vec![
            self.project_dir(workspace),
            workspace.join(".agents").join("skills"),
        ]
    }

    fn base(&self, scope: SkillScope, workspace: Option<&Path>) -> PathBuf {
        match scope {
            SkillScope::Global => self.global_dir.clone(),
            SkillScope::Project => {
                workspace
                    .map(|w| self.project_dir(w))
                    .unwrap_or_else(|| self.global_dir.clone())
            }
        }
    }

    /// 校验技能名（将作为目录名，防止逃逸 scope 目录）。
    pub fn validate_name(name: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Skill name is required.".into());
        }
        if name.len() > 64 {
            return Err("Skill name too long (limit 64 characters).".into());
        }
        if name.contains("..") || name.contains('/') || name.contains('\\') {
            return Err("Skill name may only contain letters, digits, dots, dashes, and underscores.".into());
        }
        let valid = name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if !valid || name.starts_with('.') {
            return Err("Skill name may only contain letters, digits, dots, dashes, and underscores.".into());
        }
        Ok(name.to_string())
    }

    /// 定位技能，最局部优先（项目候选目录在全局之前）。
    pub fn find(&self, name: &str, workspace: Option<&Path>) -> Result<(PathBuf, SkillScope), String> {
        let name = Self::validate_name(name)?;
        if let Some(ws) = workspace {
            for dir in self.project_dirs(ws) {
                if dir.join(&name).join("SKILL.md").is_file() {
                    return Ok((dir.join(name), SkillScope::Project));
                }
            }
        }
        if self.global_dir.join(&name).join("SKILL.md").is_file() {
            return Ok((self.global_dir.join(name), SkillScope::Global));
        }
        Err(format!("Unknown skill: {name}"))
    }

    /// 创建技能。
    pub fn create(
        &self,
        name: &str,
        description: &str,
        instructions: &str,
        scope: SkillScope,
        workspace: Option<&Path>,
    ) -> Result<(PathBuf, SkillScope), String> {
        let name = Self::validate_name(name)?;
        if instructions.trim().is_empty() {
            return Err("Skill instructions are required.".into());
        }
        let base = self.base(scope, workspace);
        let folder = base.join(&name);
        if folder.join("SKILL.md").is_file() {
            return Err(format!("A skill named '{name}' already exists in that scope."));
        }
        write_skill_md(&folder, &name, description, instructions, "");
        Ok((folder, scope))
    }

    /// 更新技能（原地重写 SKILL.md 字段，资源文件不动）。
    pub fn update(
        &self,
        name: &str,
        description: Option<&str>,
        instructions: Option<&str>,
        workspace: Option<&Path>,
    ) -> Result<(), String> {
        let (folder, _scope) = self.find(name, workspace)?;
        let current = parse_skill(&folder.join("SKILL.md"))
            .ok_or_else(|| format!("Unknown skill: {name}"))?;
        let desc = description.unwrap_or(&current.description);
        let instr = instructions.unwrap_or(&current.instructions);
        if instr.trim().is_empty() {
            return Err("Skill instructions are required.".into());
        }
        write_skill_md(&folder, &current.name, desc, instr, "");
        Ok(())
    }

    /// 删除技能。
    pub fn delete(&self, name: &str, workspace: Option<&Path>) -> Result<(), String> {
        let (folder, _scope) = self.find(name, workspace)?;
        if folder.is_symlink() {
            std::fs::remove_file(&folder).map_err(|e| e.to_string())?;
            return Ok(());
        }
        std::fs::remove_dir_all(&folder).map_err(|e| e.to_string())
    }

    /// 已禁用的技能名（个人设置，存活于重启）。
    pub fn disabled_names(&self) -> std::collections::HashSet<String> {
        match std::fs::read_to_string(&self.settings_path) {
            Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("disabled").cloned())
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .map(|v| v.into_iter().collect())
                .unwrap_or_default(),
            Err(_) => std::collections::HashSet::new(),
        }
    }

    /// 设置启用/禁用状态。
    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        let name = Self::validate_name(name)?;
        let mut disabled = self.disabled_names();
        if enabled {
            disabled.remove(&name);
        } else {
            disabled.insert(name);
        }
        let mut list: Vec<String> = disabled.into_iter().collect();
        list.sort();
        if let Some(parent) = self.settings_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let data = serde_json::json!({ "disabled": list });
        let json = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
        std::fs::write(&self.settings_path, json).map_err(|e| e.to_string())
    }
}

fn write_skill_md(folder: &Path, name: &str, description: &str, instructions: &str, source: &str) {
    let mut lines = vec!["---".to_string(), format!("name: {name}"), format!("description: {description}")];
    if !source.is_empty() {
        lines.push(format!("source: {source}"));
    }
    lines.push("---".to_string());
    lines.push(String::new());
    lines.push(instructions.trim().to_string());
    lines.push(String::new());
    let _ = std::fs::create_dir_all(folder);
    let _ = std::fs::write(folder.join("SKILL.md"), lines.join("\n"));
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
