//! 会话状态数据结构。
//!
//! 该结构被序列化到项目 config，供 `--resume` 恢复 worktree 上下文。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 一个 worktree 会话的完整状态。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorktreeSession {
    /// 进入 worktree 前的原始工作目录。
    pub original_cwd: PathBuf,
    /// worktree 的绝对路径。
    pub worktree_path: PathBuf,
    /// slug 名（已拍平，不含 `/`）。
    pub worktree_name: String,
    /// 分支名，如 `worktree/<slug>`。
    pub worktree_branch: Option<String>,
    /// 进入前的分支。
    pub original_branch: Option<String>,
    /// 进入前的 HEAD commit（用于变更检测基线）。
    pub original_head_commit: Option<String>,
    /// 创建此 worktree 的会话 ID。
    pub session_id: String,
    /// 是否由 hook 创建（非 git VCS）。
    pub hook_based: bool,
    /// 可选的 sparse-checkout 路径。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sparse_paths: Vec<String>,
}

impl WorktreeSession {
    /// 是否为子智能体 worktree（无会话状态）。
    pub fn is_agent(&self) -> bool {
        self.session_id.is_empty()
    }
}
