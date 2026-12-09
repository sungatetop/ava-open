//! settle 输出转存：任务终态时把输出环全量快照写盘，供 Agent 越界复查。
//!
//! 形态 2（最小落地）：仅 settle 时转存一次（运行中丢头不补），文件路径
//! 经 [`crate::jobs::JobView::log_file`] 暴露给工具面；会话销毁时
//! [`SpillStore::remove_owner`] 连带删除目录，文件生命周期 = 会话生命周期
//! （无 GC 需求）。根目录由装配方注入（ava-server 传数据根 `jobs/`），
//! toolkit 不依赖任何数据目录模块。

use std::fs;
use std::path::PathBuf;

use super::types::{JobId, SessionId};

/// 转存存储：`<root>/<owner>/<job_id>.log`（owner = 会话 id，文件名安全）。
pub struct SpillStore {
    root: PathBuf,
}

impl SpillStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 写入转存文件（父目录按需创建）。失败静默降级（warn）返回 `None`，
    /// 不影响 settle 语义——转存是观测增强，非正确性依赖。
    pub fn write(&self, owner: &SessionId, id: &JobId, text: &str) -> Option<PathBuf> {
        let dir = self.owner_dir(owner);
        let path = dir.join(format!("{id}.log"));
        let result = fs::create_dir_all(&dir).and_then(|()| fs::write(&path, text));
        if let Err(err) = result {
            tracing::warn!(owner = %owner, job = %id, error = %err, "job spill write failed");
            return None;
        }
        Some(path)
    }

    /// 会话销毁：删除该 owner 的转存目录（含全部任务文件）。
    pub fn remove_owner(&self, owner: &SessionId) {
        let _ = fs::remove_dir_all(self.owner_dir(owner));
    }

    fn owner_dir(&self, owner: &SessionId) -> PathBuf {
        self.root.join(owner.as_str())
    }
}

#[cfg(test)]
#[path = "spill_tests.rs"]
mod tests;
