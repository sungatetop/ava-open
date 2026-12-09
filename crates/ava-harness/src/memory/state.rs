//! 提取游标与整合节流状态（落盘规范）。
//!
//! 游标记录每个会话已提取到的 item uuid（会话内提取位置指针），避免重复提取；
//! 整合计数/时间戳节流控制 Phase-2 去重的触发频率。会话 JSONL 无 meta 字段，
//! 故游标独立持久化到记忆根目录下的 `.extract-state.json`（原子写）。
//!
//! 本模块只定义状态结构与读写；由谁推进游标、何时触发整合，见
//! `docs/design/ava-memory-two-phase-design.md`（forkAgent 编排层）。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::memory::Result;

/// 提取游标 state 文件名（位于记忆根目录下，纯文件、无数据库）。
pub const EXTRACT_STATE_FILE: &str = ".extract-state.json";

/// 整合触发阈值：有新增记忆的会话数（`AVA_MEMORY_CONSOLIDATE_THRESHOLD` 可覆盖）。
pub const DEFAULT_CONSOLIDATE_EVERY_SESSIONS: usize = 5;
/// 整合最小间隔（7 天）：即使会话数不足也做一次去重/清理。
pub const CONSOLIDATE_MIN_INTERVAL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// 整合会话数阈值环境变量。
pub const CONSOLIDATE_THRESHOLD_ENV: &str = "AVA_MEMORY_CONSOLIDATE_THRESHOLD";

/// 整合会话数阈值（环境变量覆盖，缺省 `DEFAULT_CONSOLIDATE_EVERY_SESSIONS`）。
pub fn consolidate_threshold() -> usize {
    std::env::var(CONSOLIDATE_THRESHOLD_ENV)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_CONSOLIDATE_EVERY_SESSIONS)
}

/// 单会话提取游标。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionCursor {
    /// 已处理到的 item uuid（`lastMemoryMessageUuid`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// 上次提取时间戳（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
}

/// 游标 state 文件内容。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtractState {
    #[serde(default)]
    pub sessions: BTreeMap<String, SessionCursor>,
    /// 上次整合（Phase-2）时间戳（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_consolidate_ms: Option<u64>,
    /// 上次整合以来有新增记忆的会话数。
    #[serde(default)]
    pub sessions_since_consolidate: usize,
}

/// 读取游标 state；文件缺失或损坏时视为空（首次运行 / 容忍脏数据）。
pub fn load_state(path: &Path) -> ExtractState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 原子写游标 state（临时文件 + rename，避免半写文件）。
pub fn save_state(path: &Path, state: &ExtractState) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 整合到期判定：会话数达标，或已有记忆且距上次整合超过最小间隔（从未整合过视为到期）。
pub fn consolidate_due(
    sessions_since: usize,
    last_consolidate_ms: Option<u64>,
    now_ms: u64,
    threshold: usize,
    has_memories: bool,
) -> bool {
    if sessions_since >= threshold {
        return true;
    }
    if !has_memories {
        return false;
    }
    match last_consolidate_ms {
        None => true,
        Some(t) => now_ms.saturating_sub(t) >= CONSOLIDATE_MIN_INTERVAL_MS,
    }
}

/// 当前时间戳（毫秒）。
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
