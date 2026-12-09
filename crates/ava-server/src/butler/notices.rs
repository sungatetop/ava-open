//! `notices` — 通知信箱持久化（`butler_notice` 系统通报 append-only 日志）。
//!
//! 信箱的唯一后端生产者是通知聚合器的 flush 合并摘要（notification.rs）；
//! 本模块在广播的同时把摘要落盘到 `notices.jsonl`，使信箱历史跨重启可回看
//! （此前为纯前端内存，重启即丢）。登录态落用户分区
//! `users/<uid>/butler/notices.jsonl`（分区由调用方显式传入 `UserPartition`，
//! 与 roster/attention 同一收口形态；旧机器级文件首次读取/写入时幂等搬迁，
//! UX 报告 10.5），未登录回退机器级 `<AVA_HOME>/butler/notices.jsonl`。

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::BUTLER_DIR;
use crate::utils::now_str;
use ava_harness::transcript::next_uuid;
use ava_harness::transcript::UserPartition;

/// 信箱日志文件名（登录态 `users/<uid>/butler/notices.jsonl`，未登录机器级
/// `<data_dir>/butler/notices.jsonl`）。
pub(crate) const NOTICES_FILE: &str = "notices.jsonl";

/// 信箱条目（落盘形态；对齐前端 `ButlerInboxItem`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticeEntry {
    /// 稳定 id（uuid；前端按 id 与实时事件去重）。
    pub id: String,
    /// 注意力级别（L2/L3/L4）。
    pub level: String,
    pub title: String,
    pub body: String,
    /// 关联 worker 会话（聚合摘要为 None）。
    #[serde(default)]
    pub session_id: Option<String>,
    /// ISO 风格时间戳（`now_str`）。
    pub ts: String,
}

/// 进程内追加写锁（flush 落盘与信箱路由读取/搬迁并发串行化）。
static APPEND_LOCK: Mutex<()> = Mutex::new(());

/// 旧机器级 notices.jsonl 幂等搬迁进用户分区（复制式，保留旧文件——不与
/// 运行中写句柄竞争）。append-only 日志整文件字节复制即可（load 侧本就
/// 静默跳过损坏行）；搬迁失败仅告警，读取回退空。
fn migrate_legacy(legacy: &Path, path: &Path) {
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    match fs::read(legacy).and_then(|raw| fs::write(path, raw)) {
        Ok(()) => tracing::info!(
            from = %legacy.display(),
            to = %path.display(),
            "旧机器级 notices.jsonl 已搬迁进用户分区"
        ),
        Err(err) => tracing::warn!(
            error = %err,
            from = %legacy.display(),
            "旧机器级 notices.jsonl 搬迁失败，本次读取回退空"
        ),
    }
}

/// 解析信箱日志路径（显式分区）：生效路径落 `<partition.root()>/butler/`，旧机器级路径仅在两者不同时作为一次性搬迁来源。
fn resolve_paths_in(partition: &UserPartition) -> (PathBuf, Option<PathBuf>) {
    let path = partition.root().join(BUTLER_DIR).join(NOTICES_FILE);
    let machine = partition.data_dir().join(BUTLER_DIR).join(NOTICES_FILE);
    let legacy = (machine != path).then_some(machine);
    (path, legacy)
}

/// 追加一条系统通报（登录态落用户分区，先幂等搬迁旧机器级历史；IO 失败
/// 仅记日志，不影响事件广播）。
pub(crate) fn append_in(
    partition: &UserPartition,
    level: &str,
    title: &str,
    body: &str,
    session_id: Option<&str>,
) {
    let entry = NoticeEntry {
        id: next_uuid(),
        level: level.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        session_id: session_id.map(str::to_string),
        ts: now_str(),
    };
    let _guard = APPEND_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (path, legacy) = resolve_paths_in(partition);
    if let Some(legacy) = legacy {
        migrate_legacy(&legacy, &path);
    }
    if let Some(parent) = path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            tracing::debug!(error = %err, "butler notices 目录创建失败，信箱条目未落盘");
            return;
        }
    }
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut file) => {
            if let Err(err) = writeln!(
                file,
                "{}",
                serde_json::to_string(&entry).unwrap_or_default()
            ) {
                tracing::debug!(error = %err, "butler notices 写入失败");
            }
        }
        Err(err) => tracing::debug!(error = %err, "butler notices 打开失败"),
    }
}

/// 尾部窗口读取（信箱历史分页，时间正序）：`offset` = 从末尾往前跳过的条数，
/// `limit` = 窗口大小。返回正序窗口与「是否还有更早条目」。
pub fn load_window_in(
    partition: &UserPartition,
    offset: usize,
    limit: usize,
) -> (Vec<NoticeEntry>, bool) {
    let (path, legacy) = resolve_paths_in(partition);
    if let Some(legacy) = legacy {
        // 搬迁与 append 同锁串行，避免迁移写与新通报追加交错。
        let _guard = APPEND_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        migrate_legacy(&legacy, &path);
    }
    let Ok(raw) = fs::read_to_string(&path) else {
        return (Vec::new(), false);
    };
    let all: Vec<NoticeEntry> = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let end = all.len().saturating_sub(offset);
    let start = end.saturating_sub(limit);
    (all[start..end].to_vec(), start > 0)
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
