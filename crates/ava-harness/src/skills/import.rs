//! `import` — 技能包导入（zip 归档：根目录或单一顶层目录包含 `SKILL.md`）。
//!
//! Agent Skills 以 zip 归档分发（`.zip` / `.skill`）：根目录或单一顶层目录包含
//! `SKILL.md`（YAML frontmatter：`name` / `description` 必填），其余为可选资源
//! （`scripts/` / `references/` / `assets/` 等）。本模块负责解包与规范校验，
//! scope 选择与落盘由上层（`SkillsManager`）完成。

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use crate::skills::model::parse_skill;

/// 解包结果：技能名（规范校验后）、描述与已解包的技能目录（位于 `work_dir` 下）。
pub struct ImportedSkill {
    pub name: String,
    pub description: String,
    /// 已解包的技能根目录（含 SKILL.md），由调用方负责复制与清理。
    pub dir: PathBuf,
}

/// 解包技能 zip（`.zip` / `.skill`）到 `work_dir`，并按打包规范校验。
///
/// - `SKILL.md` 位于归档根目录，或唯一顶层目录内（二者只允许其一）。
/// - frontmatter `name`：1-64 字符，小写字母/数字/连字符，不得以 `-` 开头或结尾、
///   不得含连续 `-`；缺省回退到顶层目录名。
/// - frontmatter `description`：必填，1-1024 字符。
///
/// 兼容性：Windows 打包工具（资源管理器 / Compress-Archive）可能把条目分隔符写成
/// `\`，这里统一归一化为 `/` 后再校验与解包（zip-slip 防护照常生效）。
pub fn extract_skill_zip(bytes: &[u8], work_dir: &Path) -> Result<ImportedSkill, String> {
    if bytes.len() < 4 || !bytes.starts_with(b"PK\x03\x04") {
        return Err("不是有效的技能包：仅支持 zip 归档（.zip / .skill）。".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("技能包解压失败：{e}"))?;

    // 条目名校验：归一化 `\` → `/` 后，拒绝绝对路径与 `..` 逃逸。
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| normalize_entry(f.name())))
        .collect();
    for name in &names {
        let invalid = |msg: &str| format!("技能包包含非法路径条目：{name}（{msg}）");
        if name.is_empty() || name.starts_with('/') {
            return Err(invalid("绝对路径"));
        }
        if name.len() >= 2 && name.as_bytes()[1] == b':' {
            return Err(invalid("盘符路径"));
        }
        if name.split('/').any(|seg| seg == "..") {
            return Err(invalid(".. 逃逸"));
        }
    }

    // 定位 SKILL.md：归档根 `SKILL.md` 或唯一的 `<dir>/SKILL.md`。
    let md_names: Vec<&String> = names.iter().filter(|n| is_root_skill_md(n)).collect();
    if md_names.is_empty() {
        return Err("技能包缺少 SKILL.md（应位于归档根目录或单一顶层目录内）。".into());
    }
    if md_names.len() > 1 {
        return Err("技能包含多个 SKILL.md（顶层目录必须唯一）。".into());
    }
    let md_name = md_names[0].as_str();

    // 解包全部条目到 work_dir。
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| format!("技能包读取失败：{e}"))?;
        let normalized = normalize_entry(file.name());
        let Some(dest) = safe_join(work_dir, &normalized) else {
            continue;
        };
        if file.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| format!("创建目录失败：{e}"))?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).map_err(|e| format!("读取条目失败：{e}"))?;
        std::fs::write(&dest, buf).map_err(|e| format!("写入条目失败：{e}"))?;
    }

    let md_path = work_dir.join(md_name.replace('/', std::path::MAIN_SEPARATOR_STR));
    let skill = parse_skill(&md_path).ok_or_else(|| "SKILL.md 解析失败。".to_string())?;

    let name = validate_spec_name(&skill.name)?;
    let description = skill.description.trim();
    if description.is_empty() {
        return Err("SKILL.md 缺少 description（agentskills 规范要求必填）。".into());
    }
    if description.chars().count() > 1024 {
        return Err("SKILL.md description 超长（上限 1024 字符）。".into());
    }

    Ok(ImportedSkill {
        name,
        description: description.to_string(),
        dir: md_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| work_dir.to_path_buf()),
    })
}

/// 归一化 zip 条目名：`\` → `/`（Windows 打包工具常见形态），去掉尾部 `/`。
fn normalize_entry(name: &str) -> String {
    let name = name.replace('\\', "/");
    match name.strip_suffix('/') {
        Some(stripped) => stripped.to_string(),
        None => name,
    }
}

/// SKILL.md 条目：归档根（`SKILL.md`）或深度为 1 的目录（`<dir>/SKILL.md`）。
fn is_root_skill_md(name: &str) -> bool {
    let name = name.strip_suffix('/').unwrap_or(name);
    if name == "SKILL.md" {
        return true;
    }
    match name.split_once('/') {
        Some((dir, "SKILL.md")) => !dir.is_empty() && !dir.contains('/'),
        _ => false,
    }
}

/// 将 zip 条目名安全拼接进 `base`（调用前已拒绝非法条目，此处兜底返回 None）。
fn safe_join(base: &Path, name: &str) -> Option<PathBuf> {
    if name.contains('\\') || name.contains("..") {
        return None;
    }
    let rel = name
        .split('/')
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>();
    if rel.is_empty() {
        return None;
    }
    let mut dest = base.to_path_buf();
    for seg in rel {
        dest.push(seg);
    }
    Some(dest)
}

/// 技能名打包规范校验：1-64 字符，`[a-z0-9]` + 连字符，
/// 不得以 `-` 开头/结尾、不得含连续 `-`。
fn validate_spec_name(name: &str) -> Result<String, String> {
    let invalid = |msg: &str| Err(format!("SKILL.md name 不符合 agentskills 规范：{msg}"));
    if name.is_empty() {
        return invalid("name 必填");
    }
    if name.len() > 64 {
        return invalid("长度上限 64 字符");
    }
    if name.starts_with('-') || name.ends_with('-') {
        return invalid("不得以连字符开头或结尾");
    }
    if name.contains("--") {
        return invalid("不得包含连续连字符");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return invalid("仅允许小写字母、数字与连字符");
    }
    Ok(name.to_string())
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
