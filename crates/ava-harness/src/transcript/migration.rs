//! 旧版哈希项目目录 → dsh 式可读键目录的一次性迁移。
//!
//! 旧 `project_dir_for` 产出 `<basename>-<fingerprint:08x>`（FNV-1a u64），
//! 哈希不可逆：迁移时通过「对已知工作区路径逐变体重算指纹并匹配目录后缀」
//! 反推归属，匹配成功的目录重命名（或合并）为 `project_key` 结果；
//! 无法归属的目录原样保留并在报告中标注，不丢任何数据。

use std::path::{Path, PathBuf};

/// 单个遗留目录的迁移结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMigrationRecord {
    /// projects/ 下的原目录名。
    pub dir: String,
    /// 反推出的工作区路径（未匹配成功则为 `None`）。
    pub workspace: Option<String>,
    /// 迁移动作。
    pub action: LegacyMigrationAction,
}

/// 迁移动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyMigrationAction {
    /// 目录已重命名为新键。
    Renamed { to: String },
    /// 目标键已存在，已把不冲突的子项并入（冲突子项保留在原目录）。
    Merged { to: String, moved: usize, skipped: usize },
    /// 目录名已是新键或无需变更。
    Skipped,
    /// 未能归属到任何已知工作区，保持原样。
    Unmatched,
}

/// 旧版项目目录 id（`<消毒 basename>-<fingerprint:08x>`）。
///
/// 仅供迁移期构造「旧 id → 新 id」映射；运行时一律使用 [`crate::transcript::project_dir_for`]。
pub fn legacy_project_dir_id(workspace_root: &Path) -> String {
    let basename = workspace_root
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("root");
    let basename_sanitized: String = basename
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    format!("{basename_sanitized}-{:08x}", crate::transcript::fingerprint(workspace_root))
}

/// 判断目录名是否为旧哈希格式（`<任意前缀>-<8..16 位十六进制>`）。
fn is_legacy_dir_name(name: &str) -> bool {
    let Some((_, suffix)) = name.rsplit_once('-') else {
        return false;
    };
    let len = suffix.len();
    (8..=16).contains(&len) && suffix.chars().all(|c| c.is_ascii_hexdigit())
}

/// 由候选路径生成指纹匹配变体（覆盖 canonicalize 的 `\\?\` 前缀、尾分隔符差异）。
fn path_variants(workspace: &str) -> Vec<String> {
    let mut variants = vec![workspace.to_string()];
    let trimmed = workspace.trim_end_matches(['/', '\\']);
    if trimmed != workspace {
        variants.push(trimmed.to_string());
    } else {
        variants.push(format!("{workspace}\\"));
    }
    // verbatim 前缀剥离不依赖 canonicalize 成功（目标路径可能已不存在）。
    let stripped = crate::transcript::strip_verbatim_prefix(workspace);
    if stripped != workspace {
        variants.push(stripped);
    }
    let path = PathBuf::from(workspace);
    if let Ok(canon) = path.canonicalize() {
        let canon = canon.to_string_lossy().to_string();
        variants.push(canon.clone());
        let canon_stripped = crate::transcript::strip_verbatim_prefix(&canon);
        if canon_stripped != canon {
            variants.push(canon_stripped);
        }
    }
    variants.sort();
    variants.dedup();
    variants
}

/// 尝试用已知工作区路径反推遗留目录的归属：指纹后缀匹配即认为命中。
/// 返回剥离 verbatim 前缀后的规范路径（作为新可读键的编码输入）。
fn resolve_workspace(dir_name: &str, known_workspaces: &[String]) -> Option<String> {
    let suffix = dir_name.rsplit_once('-')?.1;
    let target = u64::from_str_radix(suffix, 16).ok()?;
    for workspace in known_workspaces {
        for variant in path_variants(workspace) {
            if crate::transcript::fingerprint(Path::new(&variant)) == target {
                return Some(crate::transcript::strip_verbatim_prefix(workspace));
            }
        }
    }
    None
}

/// 迁移 `<data_dir>/projects/` 下的旧哈希目录为 `project_key` 可读键目录。
///
/// `known_workspaces` 为调用方收集的工作区路径候选（如 workspaces 表、
/// active_workspace.json、信任列表等）。幂等：迁移后旧目录消失，重跑无操作。
pub fn migrate_legacy_project_dirs(
    data_dir: &Path,
    known_workspaces: &[String],
) -> std::io::Result<Vec<LegacyMigrationRecord>> {
    let projects_dir = data_dir.join("projects");
    let mut records = Vec::new();
    let Ok(entries) = std::fs::read_dir(&projects_dir) else {
        return Ok(records);
    };
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        if dir_name.starts_with("--") && dir_name.ends_with("--") {
            continue;
        }
        if !is_legacy_dir_name(&dir_name) {
            continue;
        }
        let Some(workspace) = resolve_workspace(&dir_name, known_workspaces) else {
            records.push(LegacyMigrationRecord {
                dir: dir_name,
                workspace: None,
                action: LegacyMigrationAction::Unmatched,
            });
            continue;
        };
        let new_name = crate::transcript::project_key(&workspace);
        if new_name == dir_name {
            records.push(LegacyMigrationRecord {
                dir: dir_name,
                workspace: Some(workspace),
                action: LegacyMigrationAction::Skipped,
            });
            continue;
        }
        let target = projects_dir.join(&new_name);
        let action = if target.exists() {
            merge_dirs(&entry.path(), &target)
        } else {
            std::fs::rename(entry.path(), &target)?;
            LegacyMigrationAction::Renamed { to: new_name }
        };
        records.push(LegacyMigrationRecord {
            dir: dir_name,
            workspace: Some(workspace),
            action,
        });
    }
    Ok(records)
}

/// 把 `src` 的子项并入已存在的 `dst`；同名冲突保留 `dst` 侧并跳过。
fn merge_dirs(src: &Path, dst: &Path) -> LegacyMigrationAction {
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let Ok(children) = std::fs::read_dir(src) else {
        return LegacyMigrationAction::Merged { to: dst.to_string_lossy().to_string(), moved, skipped };
    };
    for child in children.flatten() {
        let name = child.file_name();
        let target = dst.join(&name);
        if target.exists() {
            skipped += 1;
            continue;
        }
        if std::fs::rename(child.path(), &target).is_ok() {
            moved += 1;
        } else {
            skipped += 1;
        }
    }
    // 源目录已空则清理；仍有冲突残留则保留备查。
    if std::fs::read_dir(src).map(|mut it| it.next().is_none()).unwrap_or(false) {
        let _ = std::fs::remove_dir(src);
    }
    LegacyMigrationAction::Merged {
        to: dst.to_string_lossy().to_string(),
        moved,
        skipped,
    }
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;
