//! 团队数据目录迁移。
//!
//! 两段迁移，均在启动期执行、均幂等：
//!
//! 1. [`migrate_legacy_teams`]：`projects/<project-dir>/teams/` → `<data>/teams/`。
//!    旧版团队元数据按 `project_dir_for(workspace_root)` 落到某个项目目录下，导致
//!    `workspace_root` / 激活工作区变化后团队列表「集体消失」（列表只读单一目录）。
//! 2. [`migrate_teams_to_partitions`]：`<data>/teams/` → `<data>/users/<uid>/teams/`
//!    （ADR-008：团队元数据按登录用户隔离）。归属判定顺序见该函数文档；迁移完成后
//!    删除全局 `teams/`（不保留只读回退，否则跨用户可见面未消除）。
//!
//! 第一段迁移幂等：合并索引（按 `team_id` 去重）→ 搬迁团队目录（目标已存在则跳过）→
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

// ---- 第二段：全局 teams/ → 用户分区（ADR-008） ----

/// 分区迁移标记文件名（位于全局 `teams/` 内；存在即视为已迁移）。
const PARTITION_MARKER: &str = ".migrated-to-partitions";

/// 分区迁移报告。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PartitionMigrateReport {
    /// 已迁入用户分区的团队数。
    pub migrated: usize,
    /// 归属判定失败且无 fallback owner，保留在全局目录的团队 id。
    pub skipped: Vec<String>,
    /// 迁移前备份目录（无迁移动作时为 `None`）。
    pub backup_dir: Option<PathBuf>,
}

/// 把全局 `<data>/teams/` 按归属迁入 `<data>/users/<uid>/teams/`（ADR-008）。
///
/// 归属判定顺序：
/// 1. `team.json` 已有 `owner_uid` → 直接采用；
/// 2. `workspace_path` 命中 `workspace_owners` 中某用户注册的工作区 → 该用户；
/// 3. 以上皆不命中 → `fallback_owner`。
///
/// `workspace_owners` 为 `uid → 该用户已注册工作区路径`（调用方经工作区注册表
/// 按分区枚举后传入，避免本模块直接依赖注册表）。
///
/// 判定失败且无 `fallback_owner` 的团队**不迁移**，保留在全局目录并记入
/// [`PartitionMigrateReport::skipped`]（不静默丢弃）。
///
/// 幂等：标记文件 `<data>/teams/.migrated-to-partitions` 存在即跳过；全局目录
/// 不存在亦跳过。迁移前把全局目录整体备份到 `<data>/teams.bak-<ts>/`（保留一个
/// 版本，报告输出路径），迁移成功后删除全局目录——不保留只读回退，否则跨用户
/// 可见面未消除。
pub fn migrate_teams_to_partitions(
    data_dir: &Path,
    workspace_owners: &[(String, Vec<PathBuf>)],
    fallback_owner: Option<&str>,
) -> Result<PartitionMigrateReport, String> {
    let global = data_dir.join(TEAMS_DIR);
    if !global.is_dir() || global.join(PARTITION_MARKER).exists() {
        return Ok(PartitionMigrateReport::default());
    }

    // 收集待迁移团队（目录名即 team_id；跳过索引与标记文件）。
    let mut team_ids: Vec<String> = fs::read_dir(&global)
        .map_err(|e| format!("读取 {} 失败: {e}", global.display()))?
        .filter_map(std::result::Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    team_ids.sort();
    if team_ids.is_empty() {
        // 无团队：仅落标记，避免每次启动重复扫描。
        let _ = fs::write(global.join(PARTITION_MARKER), b"");
        return Ok(PartitionMigrateReport::default());
    }

    // 备份（整体复制，保留一个版本）。
    let backup_dir = data_dir.join(format!("teams.bak-{}", now_millis()));
    copy_dir(&global, &backup_dir)
        .map_err(|e| format!("备份 {} 失败: {e}", global.display()))?;

    // 各用户已注册工作区（用于归属判定 2）。
    let owners = workspace_owners;

    let mut report = PartitionMigrateReport {
        backup_dir: Some(backup_dir),
        ..Default::default()
    };
    for team_id in team_ids {
        let src = global.join(&team_id);
        let def_path = src.join("team.json");
        let mut def: Option<TeamDef> = read_json(&def_path).ok();
        let owner = def
            .as_ref()
            .and_then(|d| d.owner_uid.clone())
            .or_else(|| {
                def.as_ref()
                    .and_then(|d| d.workspace_path.as_deref())
                    .and_then(|ws| {
                        owners
                            .iter()
                            .find(|(_, paths)| paths.iter().any(|p| p == Path::new(ws)))
                    })
                    .map(|(uid, _)| uid.clone())
            })
            .or_else(|| fallback_owner.map(str::to_string));
        let Some(owner) = owner else {
            tracing::warn!(team = %team_id, "团队归属无法判定且无 fallback owner，保留在全局目录");
            report.skipped.push(team_id);
            continue;
        };
        // 非法 uid 直接跳过（不落非法路径）。
        let Ok(partition) = ava_harness::transcript::UserPartition::for_user(data_dir, &owner)
        else {
            tracing::warn!(team = %team_id, owner = %owner, "团队归属 uid 非法，保留在全局目录");
            report.skipped.push(team_id);
            continue;
        };
        let dest_root = partition.root().join(TEAMS_DIR);
        let dest = dest_root.join(&team_id);
        if dest.exists() {
            // 目标已存在（重复迁移/同名冲突）：保留目标，跳过本团队。
            tracing::warn!(team = %team_id, "目标分区已存在同名团队，跳过");
            report.skipped.push(team_id);
            continue;
        }
        fs::create_dir_all(&dest_root).map_err(|e| e.to_string())?;
        if fs::rename(&src, &dest).is_err() && copy_dir(&src, &dest).is_err() {
            tracing::warn!(team = %team_id, "团队目录搬迁失败，保留在全局目录");
            report.skipped.push(team_id);
            continue;
        }
        // 回填 owner_uid（归属事实落盘，供审计与后续判定）。
        if let Some(d) = def.as_mut() {
            d.owner_uid = Some(owner);
            let _ = write_json(&dest.join("team.json"), d);
        }
        // 索引按 owner 拆分写入各分区。
        let summary = read_json::<TeamIndex>(&global.join("teams.json"))
            .ok()
            .and_then(|idx| idx.teams.into_iter().find(|t| t.team_id == team_id));
        if let Some(summary) = summary {
            let index_path = dest_root.join("teams.json");
            let mut index: TeamIndex = read_json(&index_path).unwrap_or_default();
            if !index.teams.iter().any(|t| t.team_id == summary.team_id) {
                index.teams.push(summary);
            }
            write_json(&index_path, &index)?;
        }
        report.migrated += 1;
    }

    // 全部迁出（无 skipped）才删除全局目录；有残留则保留并落标记，避免重复备份。
    if report.skipped.is_empty() {
        fs::remove_dir_all(&global).map_err(|e| format!("删除全局团队目录失败: {e}"))?;
    } else {
        let _ = fs::write(global.join(PARTITION_MARKER), b"");
    }
    Ok(report)
}

/// 当前毫秒时间戳（备份目录名后缀）。
fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
