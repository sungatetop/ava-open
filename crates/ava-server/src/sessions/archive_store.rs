//! 会话归档状态存储（对齐 dsh `WorkspaceRegistry.archivedSessionIds`）。
//!
//! 归档是**用户意图**，必须持久且不可从 transcript 重建，因此独立于
//! `sessions_meta.json`（后者是纯派生缓存，损坏可重建）。两者分离后：
//!
//! - meta 损坏 → 从 transcript 重建，只丢标题，归档状态不受影响；
//! - 归档文件损坏 → 记 error 并拒绝写回（宁可本次归档不生效，也不能把
//!   全部归档会话误恢复成可见状态）。
//!
//! 文件形态：`<data_dir>/sessions_archive.json`，`{ "<sessionId>": "<归档时间>" }`。
//! 写入走 tmp + rename 原子替换。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 归档状态文件名（与 `sessions_meta.json` 平级）。
const ARCHIVE_FILE: &str = "sessions_archive.json";

/// 归档状态存储：`session_id → 归档时间（毫秒时间戳字符串）`。
pub(crate) struct ArchiveStore {
    path: PathBuf,
}

impl ArchiveStore {
    /// 在数据根目录下构造（不读盘）。
    pub(crate) fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(ARCHIVE_FILE),
        }
    }

    /// 读取全量归档状态。
    ///
    /// 文件不存在 = 无归档（正常初始态）。解析失败记 error 并返回空表——
    /// 调用方（[`Self::save`]）会因磁盘文件不可解析而拒绝写回，因此空表
    /// 不会覆盖原文件。
    pub(crate) fn load(&self) -> BTreeMap<String, String> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
            Err(e) => {
                tracing::error!(
                    path = %self.path.display(),
                    error = %e,
                    "sessions_archive 读取失败；本次不改写归档状态"
                );
                return BTreeMap::new();
            }
        };
        match serde_json::from_slice(&bytes) {
            Ok(map) => map,
            Err(e) => {
                // BOM 污染（外部工具写入）不算损坏：剥离后能解析即无损恢复。
                let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
                if stripped.len() != bytes.len() {
                    if let Ok(map) = serde_json::from_slice::<BTreeMap<String, String>>(stripped) {
                        tracing::warn!(
                            path = %self.path.display(),
                            entries = map.len(),
                            "sessions_archive 带 UTF-8 BOM，已剥离后成功解析"
                        );
                        return map;
                    }
                }
                tracing::error!(
                    path = %self.path.display(),
                    error = %e,
                    "sessions_archive 解析失败；拒绝写回以避免丢失全部归档状态，请检查文件"
                );
                BTreeMap::new()
            }
        }
    }

    /// 写回全量归档状态（tmp + rename 原子替换）。
    ///
    /// 磁盘文件存在但无法解析时**拒绝写回**：归档状态不可重建，覆盖即永久
    /// 丢失（全部归档会话会重新出现在主列表）。
    pub(crate) fn save(&self, map: &BTreeMap<String, String>) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 写前自检：磁盘现状决定是否允许覆盖（BOM 剥离后能解析即视为可写）。
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
                if serde_json::from_slice::<BTreeMap<String, String>>(stripped).is_err() {
                    tracing::error!(
                        path = %self.path.display(),
                        "sessions_archive 解析失败，拒绝写回以避免丢失全部归档状态"
                    );
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::error!(
                    path = %self.path.display(),
                    error = %e,
                    "sessions_archive 读取失败，拒绝写回以避免覆盖归档状态"
                );
                return;
            }
        }
        let Ok(bytes) = serde_json::to_vec_pretty(map) else {
            tracing::error!("sessions_archive 序列化失败");
            return;
        };
        let tmp = self.path.with_extension(format!(
            "json.tmp-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            tracing::error!(path = %tmp.display(), error = %e, "sessions_archive 临时文件写入失败");
            return;
        }
        if let Err(e) = std::fs::rename(&tmp, &self.path) {
            tracing::error!(path = %self.path.display(), error = %e, "sessions_archive 原子替换失败");
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// 标记一个会话为已归档（幂等：已归档不重复写盘）。
    pub(crate) fn archive(&self, id: &str, at: String) {
        let mut map = self.load();
        if map.contains_key(id) {
            return;
        }
        map.insert(id.to_string(), at);
        self.save(&map);
    }

    /// 取消归档（幂等：未归档不写盘）。
    pub(crate) fn unarchive(&self, id: &str) {
        let mut map = self.load();
        if map.remove(id).is_none() {
            return;
        }
        self.save(&map);
    }

    /// 会话被彻底删除时同步清理归档标记（避免归档列表残留幽灵条目）。
    pub(crate) fn forget(&self, id: &str) {
        let mut map = self.load();
        if map.remove(id).is_none() {
            return;
        }
        self.save(&map);
    }
}
