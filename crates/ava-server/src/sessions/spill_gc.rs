//! spill owner 目录 GC（M5e）。
//!
//! spill 落盘 `<分区根>/spill/<owner>/`（owner = 会话 id）。主会话删除时
//! 级联清理（`SessionService::delete` → `SpillService::remove_owner`）；
//! sidechain（子代理）的 owner 目录无法在主会话删除时枚举——sidechain
//! transcript 级联整目录删（`sidechain_gc::remove_session_sidechains`），
//! id 不可恢复——故与 sidechain GC 同构补一条启动时惰性清理：跨会话累计
//! 按最近活动时间保留最新 [`MAX_SPILL_OWNERS`] 个 owner 目录，删最旧超出
//! 部分。最近活动时间取目录内文件的最大 mtime（spill 目录仅在落盘时创建，
//! 文件 mtime 即落盘时刻；目录 mtime 在 Windows 上不可经 std 设置，测试
//! 与事实口径都以文件为准）。

use std::path::{Path, PathBuf};

use ava_harness::transcript::UserPartition;

/// 全局 spill owner 保留上限（跨会话累计，按最近活动时间新→旧保留）。
const MAX_SPILL_OWNERS: usize = 200;

/// 启动时惰性清理（服务启动一次）：对每个分区（匿名根 + 各用户分区）分别
/// 保留最新 [`MAX_SPILL_OWNERS`] 个 owner 目录。spill 根不存在时静默。
pub(crate) fn gc_spill_owners(data_dir: &Path) {
    for partition in UserPartition::list_partitions(data_dir) {
        gc_spill_owners_with_limit(&partition.spill(), MAX_SPILL_OWNERS);
    }
}

/// 扫描 `<data_dir>/spill/<owner>/`，按最近活动时间（目录内文件最大 mtime，
/// 回退目录 mtime）保留最新 `limit` 个 owner 目录。
fn gc_spill_owners_with_limit(spill_root: &Path, limit: usize) {
    let Ok(owners) = std::fs::read_dir(spill_root) else {
        return;
    };
    let mut dirs: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    for entry in owners.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(active) = last_activity_of(&path)
            .or_else(|| entry.metadata().ok().and_then(|meta| meta.modified().ok()))
        {
            dirs.push((path, active));
        }
    }
    if dirs.len() <= limit {
        return;
    }
    // 旧→新排序，删最旧超出部分（同刻目录按收集序取舍，仅影响同毫秒目录）。
    dirs.sort_by_key(|(_, active)| *active);
    let excess = dirs.len() - limit;
    for (path, _) in dirs.iter().take(excess) {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// owner 目录的最近活动时间：目录内文件的最大 mtime；无文件返回 `None`。
fn last_activity_of(owner_dir: &Path) -> Option<std::time::SystemTime> {
    std::fs::read_dir(owner_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok().and_then(|meta| meta.modified().ok()))
        .max()
}

#[cfg(test)]
#[path = "spill_gc_tests.rs"]
mod tests;
