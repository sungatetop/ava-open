//! 团队数据目录迁移：`projects/<project-dir>/teams/` → `<data>/teams/`。
//!
//! 旧版团队元数据按 `project_dir_for(workspace_root)` 落到某个项目目录下，导致
//! `workspace_root` / 激活工作区变化后团队列表「集体消失」（列表只读单一目录）。
//! 现统一收敛到数据根 `<data>/teams/`（全局唯一），团队归属工作区记入
//! `TeamDef::workspace_path`。
//!
//! 迁移幂等：合并索引（按 `team_id` 去重）→ 搬迁团队目录（目标已存在则跳过）→
//! 删除清空后的旧索引 / 空目录 → 按候选工作区回填旧团队归属（`<ws>/.teams/<teamId>`
//! 存在即认定归属）。团队工作空间 `<ws>/.teams/<teamId>/` 本身不搬迁。

use std::fs;
use std::path::{Path, PathBuf};

use super::model::{TeamDef, TeamIndex};
use super::store::{read_json, write_json, TEAMS_DIR, TEAMS_WORKSPACE_DIR};

/// 执行迁移，返回搬迁的团队目录数（无旧数据时返回 0）。
///
/// `workspace_candidates` 为已知工作区路径（workspaces 表 + 激活工作区 + 缺省工作区），
/// 用于给无归属记录的旧团队回填 `TeamDef::workspace_path`。
pub fn migrate_legacy_teams(
    data_dir: &Path,
    workspace_candidates: &[PathBuf],
) -> Result<usize, String> {
    let target = data_dir.join(TEAMS_DIR);
    let index_path = target.join("teams.json");
    let legacy_roots: Vec<PathBuf> = fs::read_dir(data_dir.join("projects"))
        .map(|entries| {
            entries
                .filter_map(std::result::Result::ok)
                .map(|entry| entry.path().join(TEAMS_DIR))
                .filter(|root| root.is_dir())
                .collect()
        })
        .unwrap_or_default();
    // 既无旧项目目录、也无全局索引：无团队数据，直接返回（不创建空目录）。
    if legacy_roots.is_empty() && !index_path.exists() {
        return Ok(0);
    }

    fs::create_dir_all(&target).map_err(|e| format!("创建团队数据目录失败: {e}"))?;
    let mut index: TeamIndex = if index_path.exists() {
        read_json(&index_path).unwrap_or_default()
    } else {
        TeamIndex::default()
    };

    let mut moved = 0usize;
    for root in &legacy_roots {
        // 索引合并（按 team_id 去重，保留既有条目）。
        if let Ok(legacy) = read_json::<TeamIndex>(&root.join("teams.json")) {
            for summary in legacy.teams {
                if !index.teams.iter().any(|t| t.team_id == summary.team_id) {
                    index.teams.push(summary);
                }
            }
        }
        // 团队目录搬迁（目标已存在则视为已迁移，保留目标）。
        if let Ok(dirs) = fs::read_dir(root) {
            for dir in dirs.filter_map(std::result::Result::ok) {
                let path = dir.path();
                let Some(team_id) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !path.is_dir() {
                    continue;
                }
                let dest = target.join(team_id);
                if dest.exists() {
                    continue;
                }
                if fs::rename(&path, &dest).is_ok() {
                    moved += 1;
                    continue;
                }
                // 跨卷等 rename 失败：先复制再删源（失败则保留源，下次重试）。
                if copy_dir(&path, &dest).is_ok() && fs::remove_dir_all(&path).is_ok() {
                    moved += 1;
                }
            }
        }
        // 旧索引条目已并入全局索引，删除旧索引与空目录（非空时不强删）。
        let _ = fs::remove_file(root.join("teams.json"));
        let _ = fs::remove_dir(root);
    }

    // 回填旧团队归属工作区（仅当记录缺失且能在候选工作区找到其 `.teams/<teamId>`；
    // 已有记录仅做 verbatim 前缀规范化）。
    for summary in &index.teams {
        let detected = detect_workspace(&target, &summary.team_id, workspace_candidates);
        backfill_team_def(
            &target.join(&summary.team_id).join("team.json"),
            detected.as_deref(),
        );
    }

    write_json(&index_path, &index)?;
    Ok(moved)
}

/// 在候选工作区中查找团队工作空间（`<ws>/.teams/<teamId>`）所在工作区。
fn detect_workspace(target: &Path, team_id: &str, candidates: &[PathBuf]) -> Option<PathBuf> {
    // 团队元数据目录必须存在，避免为已删除团队回填。
    if !target.join(team_id).is_dir() {
        return None;
    }
    candidates
        .iter()
        .find(|ws| ws.join(TEAMS_WORKSPACE_DIR).join(team_id).is_dir())
        .cloned()
}

/// 回填 `team.json` 的 `workspace_path`（文件缺失 / 解析失败时静默跳过）。
///
/// 已有记录也会规范化（去除 Windows `\\?\` verbatim 前缀），修复早期迁移产物。
fn backfill_team_def(path: &Path, workspace: Option<&Path>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(mut def) = serde_json::from_str::<TeamDef>(&raw) else {
        return;
    };
    let resolved = match def.workspace_path.as_deref() {
        Some(existing) => {
            let stripped = ava_harness::transcript::strip_verbatim_prefix(existing);
            (stripped != existing).then_some(stripped)
        }
        None => workspace.map(|ws| ws.to_string_lossy().to_string()),
    };
    let Some(ws) = resolved else {
        return;
    };
    def.workspace_path = Some(ws);
    let _ = write_json(path, &def);
}

/// 递归复制目录（跨卷 rename 失败时的回退路径）。
fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
