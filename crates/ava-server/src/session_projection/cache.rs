//! 投影 State 落盘缓存（Phase 4）：离线冷读重放产出的投影快照落盘到
//! `<data_dir>/projects/<project-dir>/projection-cache/<sessionId>/`，
//! 后续 baseline 请求在水位校验通过时直接读缓存，跳过全量 transcript 重放
//! （长会话 WS baseline 加速）。
//!
//! 校验口径：transcript 非空行数 == 缓存水位（与 `read_items` 的
//! `items.len()` 一致：跳过空白行）。任何不一致（追加/压缩/损坏）、版本不符
//! 或文件损坏均按未命中处理，走调用方的全量重放路径并回写新缓存——缓存是
//! 加速路径，不是事实源。

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use ava_harness::transcript::projection::{ProjectionKey, ProjectionSnapshot};

/// 缓存格式版本：结构变更时 +1，旧缓存按校验失败丢弃重放。
const CACHE_VERSION: u32 = 1;
/// 缓存文件名。
const STATE_FILE: &str = "state.json";

/// 落盘缓存条目（快照 + 格式版本）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CachedProjection {
    version: u32,
    as_of_seq: u64,
    values: BTreeMap<ProjectionKey, serde_json::Value>,
}

/// 会话缓存目录：`<transcript 所在项目目录>/projection-cache/<sessionId>/`。
fn cache_dir(transcript_path: &Path, session_id: &str) -> PathBuf {
    transcript_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("projection-cache")
        .join(session_id)
}

/// transcript 非空行数（与 [`ava_harness::transcript::read_items`] 的
/// `items.len()` 口径一致：跳过空白行）。读取失败返回 `None`（按未命中处理）。
fn count_nonempty_lines(path: &Path) -> Option<u64> {
    let f = fs::File::open(path).ok()?;
    let reader = BufReader::new(f);
    let mut count = 0u64;
    for line in reader.lines().map_while(std::result::Result::ok) {
        if !line.trim().is_empty() {
            count += 1;
        }
    }
    Some(count)
}

/// 读取并校验缓存：文件缺失 / 解析失败 / 版本不符 / 水位不匹配一律返回
/// `None`（调用方走全量重放路径）。
pub fn load_valid(transcript_path: &Path, session_id: &str) -> Option<ProjectionSnapshot> {
    let raw = fs::read_to_string(cache_dir(transcript_path, session_id).join(STATE_FILE)).ok()?;
    let entry: CachedProjection = serde_json::from_str(&raw).ok()?;
    if entry.version != CACHE_VERSION {
        return None;
    }
    if Some(entry.as_of_seq) != count_nonempty_lines(transcript_path) {
        return None;
    }
    Some(ProjectionSnapshot {
        as_of_seq: entry.as_of_seq,
        values: entry.values,
    })
}

/// 原子落盘缓存（同目录 tmp + rename）：加速路径，失败由调用方记日志，
/// 不阻塞 baseline 下发。
pub fn save(
    snapshot: &ProjectionSnapshot,
    transcript_path: &Path,
    session_id: &str,
) -> Result<(), String> {
    let dir = cache_dir(transcript_path, session_id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let entry = CachedProjection {
        version: CACHE_VERSION,
        as_of_seq: snapshot.as_of_seq,
        values: snapshot.values.clone(),
    };
    let json = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
    // tmp 名带 pid + 纳秒，避免同进程并发写者互踩；同目录保证 rename 同盘原子。
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!("{STATE_FILE}.{pid}.{nanos}.tmp"));
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dir.join(STATE_FILE)).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;
