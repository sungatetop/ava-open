//! `ava-worktree` — git worktree 隔离核心。
//!
//! 为会话与子智能体提供基于 git
//! worktree 的文件级隔离。本 crate 自足（只依赖 std/tokio/serde），被
//! `ava-toolkit`（工具层）、`ava-server`（子智能体隔离 / 会话状态）、
//! `ava-cli` 等消费，不反向依赖任何 ava crate。
//!
//! 核心能力：
//! - `slug` 校验 + flatten（防路径穿越 / git ref D/F 冲突）
//! - `WorktreeManager`：创建（含快速恢复）/ 保留 / 删除（fail-closed 变更检测）
//! - `count_changes`：未提交文件 + 新提交统计，失败返回 `None`（fail-closed）
//! - 会话状态 `WorktreeSession` 的序列化（供 `--resume` 恢复）

pub mod git;
pub mod manager;
pub mod publish;
pub mod session;
pub mod slug;

pub use manager::{ChangeSummary, WorktreeManager};
pub use publish::{
    HostCredential, PublishInput, PublishOutcome, RejectionReason, publish, validate_publish_branch,
};
pub use session::WorktreeSession;
pub use slug::validate_slug;

/// worktree 错误。
#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("invalid slug: {0}")]
    InvalidSlug(String),
    #[error("invalid publish request: {0}")]
    InvalidPublish(String),
    #[error("not a git repository at {0}")]
    NotARepository(String),
    #[error("git command failed ({cmd}): {stderr}")]
    GitFailed { cmd: String, stderr: String },
    #[error("failed to read worktree state: {0}")]
    State(String),
    #[error("worktree already active in this session")]
    AlreadyActive,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
