//! 改动记录 sidecar 持久化（Phase 4，方案 `docs/ava-server/solutions/workspace-changes-events-plan.md` §5）：
//! `<data_dir>/projects/<project-dir>/changes/<sessionId>.jsonl`，一行一条
//! serde 序列化的 [`ChangeRecord`]。写入侧 = recorder 记录后 append（超阈值
//! 压实：同 turn 取最新、按容量保留最近记录，限制磁盘占用）；读取侧 =
//! [`super::store::ChangesStore::ensure_loaded`] 懒加载回灌；会话删除连带
//! 清理。损坏行（截断 / 手工改动）解析失败即跳过，不阻塞其余行。

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::store::ChangeRecord;

/// sidecar 压实阈值：追加前文件超过此大小则先压实（同 turn 取最新 + 按容量
/// 保留最近记录）再写入，防止长会话无限增长。
const COMPACT_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

/// 一个会话的改动 sidecar 文件路径：
/// `<data_dir>/projects/<project-dir-for(workspace)>/changes/<sessionId>.jsonl`
/// （项目目录布局与 transcript store_dir 同源）。
pub(crate) fn sidecar_path(workspace_root: &Path, session_id: &str) -> PathBuf {
    let ws = ava_harness::transcript::canonical_workspace_root(workspace_root);
    let project_dir = ava_harness::transcript::project_dir_for(&ws);
    ava_harness::transcript::data_dir()
        .join("projects")
        .join(project_dir)
        .join("changes")
        .join(format!("{session_id}.jsonl"))
}

/// 追加一条记录：低于压实阈值时以 append 模式追加单行（保留既有历史）；
/// 达到阈值则先压实（同 turn 取最新 + 按容量保留最近记录）再整写。
/// 失败仅告警，不阻塞记录主流程。
pub(crate) fn append_record(path: &Path, record: &ChangeRecord, max_keep: usize) {
    let result = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) >= COMPACT_THRESHOLD_BYTES {
            let mut out = String::new();
            for kept in &compact_records(load_records(path), max_keep) {
                out.push_str(&serde_json::to_string(kept)?);
                out.push('\n');
            }
            out.push_str(&serde_json::to_string(record)?);
            out.push('\n');
            return std::fs::write(path, out);
        }
        // append 模式追加单行，保留既有历史（整写会截断丢历史记录）。
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .create(true)
            .append(true)
            .open(path)?;
        // 上次写入若中断导致尾部缺换行，先补一个换行，避免新记录与残行粘连。
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut tail = [0u8; 1];
            file.read_exact(&mut tail)?;
            if tail[0] != b'\n' {
                writeln!(file)?;
            }
        }
        writeln!(file, "{}", serde_json::to_string(record)?)
    })();
    if let Err(e) = result {
        tracing::warn!("workspace-changes: sidecar append failed: {e}");
    }
}

/// 读取 sidecar 全部可解析记录（文件序 = seq 序；损坏行跳过）。
pub(crate) fn load_records(path: &Path) -> Vec<ChangeRecord> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            match serde_json::from_str::<ChangeRecord>(line) {
                Ok(record) => Some(record),
                Err(e) => {
                    tracing::warn!("workspace-changes: sidecar line skipped: {e}");
                    None
                }
            }
        })
        .collect()
}

/// 删除会话 sidecar（不存在则 no-op）。
pub(crate) fn delete(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!("workspace-changes: sidecar delete failed: {e}");
        }
    }
}

/// 压实规则：同 `turn_uuid` 取最新一条（后写覆盖先写），按 `seq` 升序保留
/// 最近 `max_keep` 条。
fn compact_records(records: Vec<ChangeRecord>, max_keep: usize) -> Vec<ChangeRecord> {
    let mut by_turn: HashMap<String, ChangeRecord> = HashMap::new();
    for record in records {
        by_turn.insert(record.summary.turn_uuid.clone(), record);
    }
    let mut kept: Vec<ChangeRecord> = by_turn.into_values().collect();
    kept.sort_by_key(|r| r.seq);
    if kept.len() > max_keep {
        kept.drain(..kept.len() - max_keep);
    }
    kept
}

#[cfg(test)]
#[path = "persist_tests.rs"]
mod tests;
