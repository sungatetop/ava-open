//! sidechain transcript GC（P1-4）。
//!
//! sidechain（子智能体 transcript）落在 `<data_dir>/projects/<project-dir>/subagents/*.jsonl`，
//! 此前无清理策略（磁盘无界增长）。两条清理路径，均只动 `subagents/` 子目录，
//! 不碰主 transcript（`SessionStore` 仅扫顶层 `*.jsonl`，子目录是天然保护）：
//!
//! 1. **按会话精确删**——主会话物理删除时，只清理**归属该会话**的 sidechain
//!    （身份 sidechain 文件名带主会话 id 前缀 `named-<前8位>-*`）。同项目其他
//!    主会话的 sidechain 一律保留：`subagents/` 是项目级共享目录，整目录删除会
//!    连带毁掉其他会话的子智能体历史；
//! 2. **全局上限**——服务启动时惰性清理：跨项目累计按文件修改时间保留最近
//!    [`MAX_SIDECARS`] 个，删最旧超出部分。

use std::path::Path;

use ava_harness::transcript::UserPartition;

/// 全局 sidechain 保留上限（跨项目累计，按文件修改时间新→旧保留）。
const MAX_SIDECARS: usize = 200;

/// 主会话删除级联：只清理归属该会话的 sidechain（目录不存在时静默）。
///
/// 归属判定：身份 sidechain 文件名形如 `named-<主会话 id 前 8 位>-<identity>.jsonl`
/// （见 `subagent::host::named_sidechain_session`）。一次性 sidechain 用随机
/// agent id 命名、无法反查归属，交由全局上限 GC 回收，不在此处误删。
pub(crate) fn remove_session_sidechains(session_path: &Path) {
    let Some(project_dir) = session_path.parent() else {
        return;
    };
    let Some(session_id) = session_path.file_stem().and_then(|s| s.to_str()) else {
        return;
    };
    let scope: String = session_id.chars().take(8).collect();
    let prefix = format!("named-{scope}-");
    let dir = project_dir.join("subagents");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with(&prefix) && path.extension().is_some_and(|e| e == "jsonl") {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// 全局上限惰性清理（服务启动时一次）：保留最近 [`MAX_SIDECARS`] 个 sidechain。
/// 分区由调用方显式传入（启动时进程级当前用户分区的过渡语义，B4 统一下传）。
pub(crate) fn gc_sidechains(partition: &UserPartition) {
    gc_sidechains_with_limit(partition, MAX_SIDECARS);
}

/// 扫描 `<分区>/projects/*/subagents/*.jsonl`，按修改时间保留最近 `limit` 个。
fn gc_sidechains_with_limit(partition: &UserPartition, limit: usize) {
    let Ok(projects) = std::fs::read_dir(partition.projects()) else {
        return;
    };
    let mut files: Vec<(std::path::PathBuf, std::time::SystemTime)> = Vec::new();
    for dir in projects.filter_map(Result::ok) {
        let Ok(sidecars) = std::fs::read_dir(dir.path().join("subagents")) else {
            continue;
        };
        for file in sidecars.filter_map(Result::ok) {
            let path = file.path();
            if path.extension().is_some_and(|e| e == "jsonl") {
                if let Ok(meta) = file.metadata() {
                    if let Ok(modified) = meta.modified() {
                        files.push((path, modified));
                    }
                }
            }
        }
    }
    if files.len() <= limit {
        return;
    }
    // 旧→新排序，删最旧超出部分（mtime 相同按收集序，仅影响同毫秒文件的取舍）。
    files.sort_by_key(|(_, modified)| *modified);
    let excess = files.len() - limit;
    for (path, _) in files.iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
#[path = "sidechain_gc_tests.rs"]
mod tests;
