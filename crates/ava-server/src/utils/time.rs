//! 时间辅助（落盘时间戳字符串 / 文件修改时间）。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 当前时间（毫秒字符串）。
pub fn now_str() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_default()
}

/// 文件修改时间（毫秒字符串）。
pub fn file_mtime_str(path: &Path) -> String {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(now_str)
}
