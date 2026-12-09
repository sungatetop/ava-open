//! 工作区信任。
//! 持久化信任状态；首次访问未信任工作区时返回信任状态供 UI 提示。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

type Result<T> = std::result::Result<T, TrustError>;

/// 信任状态。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum TrustStatus {
    Trusted,
    Untrusted,
}

/// 工作区信任存储：`<state_dir>/workspace_trust.json`。
pub struct WorkspaceTrustStore {
    path: PathBuf,
    /// 规范化工作区路径 → 信任状态。
    trusted: HashMap<String, bool>,
}

impl WorkspaceTrustStore {
    pub fn new(state_dir: &Path) -> Result<Self> {
        fs::create_dir_all(state_dir)?;
        let path = state_dir.join("workspace_trust.json");
        let trusted = if path.exists() {
            serde_json::from_str(&fs::read_to_string(&path)?).unwrap_or_default()
        } else {
            HashMap::new()
        };
        Ok(Self { path, trusted })
    }

    fn normalize(path: &Path) -> String {
        path.canonicalize()
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// 查询工作区信任状态。
    pub fn status(&self, path: &Path) -> TrustStatus {
        let key = Self::normalize(path);
        if self.trusted.get(&key).copied().unwrap_or(false) {
            TrustStatus::Trusted
        } else {
            TrustStatus::Untrusted
        }
    }

    pub fn is_trusted(&self, path: &Path) -> bool {
        matches!(self.status(path), TrustStatus::Trusted)
    }

    /// 设置信任/不信任并持久化。
    pub fn set(&mut self, path: &Path, trusted: bool) -> Result<()> {
        let key = Self::normalize(path);
        self.trusted.insert(key, trusted);
        fs::write(&self.path, serde_json::to_string_pretty(&self.trusted)?)?;
        Ok(())
    }

    pub fn trust(&mut self, path: &Path) -> Result<()> {
        self.set(path, true)
    }

    pub fn untrust(&mut self, path: &Path) -> Result<()> {
        self.set(path, false)
    }
}

#[cfg(test)]
#[path = "trust_tests.rs"]
mod tests;
