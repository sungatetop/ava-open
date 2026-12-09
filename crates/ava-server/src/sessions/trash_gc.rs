//! 会话回收站（对齐 dsh「不提供物理删除」的保守取向）。
//!
//! 用户显式「彻底删除」与系统内部清理都不直接 `remove_file`，而是把
//! transcript 移入 `<分区根>/trash/<sessionId>.jsonl`，由启动期 GC 按保留期
//! 清理。这样误删有兜底窗口（历史事故：批量脚本误删 769 个会话，`remove_file`
//! 不进回收站、只能靠 NTFS 反删除）。
//!
//! 保留期默认 30 天，可用 `AVA_TRASH_RETENTION_DAYS` 覆盖（0 = 立即清理）。

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ava_harness::transcript::UserPartition;

/// 默认保留期（天）。
const DEFAULT_RETENTION_DAYS: u64 = 30;

/// 回收站目录路径（分区内 `<root>/trash`）。
pub(crate) fn trash_dir(partition: &UserPartition) -> PathBuf {
    partition.trash()
}

/// 把 transcript 移入回收站（跨卷/权限失败时降级为直接删除并记 warn）。
///
/// 目标名带纳秒后缀：同一 sessionId 反复删除不会互相覆盖。
pub(crate) fn move_to_trash(partition: &UserPartition, transcript: &Path) {
    let dir = trash_dir(partition);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), error = %e, "回收站目录创建失败，降级为直接删除");
        let _ = std::fs::remove_file(transcript);
        return;
    }
    let stem = transcript
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    let dest = dir.join(format!(
        "{stem}.{}.jsonl",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    if let Err(e) = std::fs::rename(transcript, &dest) {
        tracing::warn!(
            from = %transcript.display(),
            to = %dest.display(),
            error = %e,
            "transcript 移入回收站失败，降级为直接删除"
        );
        let _ = std::fs::remove_file(transcript);
    }
}

/// 启动期惰性清理：对每个分区（匿名根 + 各用户分区）删除回收站中超过
/// 保留期的文件。
pub(crate) fn gc_trash(data_dir: &Path) {
    let days = std::env::var("AVA_TRASH_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_RETENTION_DAYS);
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(days.saturating_mul(24 * 3600)))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for partition in UserPartition::list_partitions(data_dir) {
        gc_trash_dir(&partition.trash(), cutoff, days);
    }
}

/// 清理单个回收站目录。
fn gc_trash_dir(dir: &Path, cutoff: SystemTime, days: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut removed = 0usize;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if modified < cutoff && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        tracing::info!(removed, retention_days = days, "回收站过期文件已清理");
    }
}
