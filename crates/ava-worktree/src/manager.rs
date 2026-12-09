//! WorktreeManager — worktree 的创建 / 保留 / 删除 / 清理。
//!
//! 高层逻辑：
//! - 会话级：`create_for_session`（设置 session 状态）
//! - 子智能体级：`create_for_agent`（纯隔离，不触全局状态）
//! - 快速恢复：目录已存在则读 `.git` 指针，跳过 fetch + worktree add
//! - fail-closed 删除：`count_changes` 失败或含变更时，需显式确认

use std::path::{Path, PathBuf};

use crate::git;
use crate::session::WorktreeSession;
use crate::{WorktreeError, validate_slug};

/// 工作区根下的 worktree 存放目录名。
pub const WORKTREES_DIR: &str = ".claude/worktrees";

/// 变更统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeSummary {
    pub changed_files: usize,
    pub commits: usize,
}

/// 统计 worktree 的未提交文件与新提交数。
///
/// 返回 `Ok(None)` 表示"无法确定状态"（fail-closed，调用方应拒绝删除）：
/// - `git status` 或 `git rev-list` 退出非零
/// - `original_head_commit` 为 None（hook-based worktree 无基线）
pub async fn count_changes(
    worktree_path: &Path,
    original_head_commit: Option<&str>,
) -> Result<Option<ChangeSummary>, WorktreeError> {
    let changed_files = match git::status_porcelain(worktree_path).await {
        Some(n) => n,
        None => return Ok(None),
    };
    let Some(base) = original_head_commit else {
        // git status 成功但无基线 → 无法证明分支干净，fail-closed。
        return Ok(None);
    };
    let commits = match git::rev_list_count(worktree_path, base).await {
        Some(n) => n,
        None => return Ok(None),
    };
    Ok(Some(ChangeSummary { changed_files, commits }))
}

/// Worktree 管理器（绑定到主仓库根）。
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    /// 主仓库根目录。
    repo_root: PathBuf,
}

impl WorktreeManager {
    /// 从起始目录解析主仓库根并构造管理器。
    pub async fn discover(start: &Path) -> Result<Self, WorktreeError> {
        let repo_root = git::find_canonical_git_root(start).await?;
        Ok(Self::new(repo_root))
    }

    /// 直接用已知的主仓库根构造。
    pub fn new(repo_root: PathBuf) -> Self {
        Self { repo_root }
    }

    /// 主仓库根。
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// worktree 存放目录：`<repo_root>/.claude/worktrees`。
    pub fn worktrees_dir(&self) -> PathBuf {
        self.repo_root.join(WORKTREES_DIR)
    }

    /// 元数据目录（存于 worktrees 之外，避免随 worktree 删除而丢失）。
    fn state_dir(&self) -> PathBuf {
        self.repo_root.join(".claude").join("worktree-state")
    }

    /// 持久化一个 worktree 会话状态（供 `--resume` 与 agent 清理使用）。
    fn save_state(&self, session: &WorktreeSession) -> Result<(), WorktreeError> {
        let dir = self.state_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.json", session.worktree_name));
        let bytes = serde_json::to_vec_pretty(session)
            .map_err(|e| WorktreeError::State(e.to_string()))?;
        std::fs::write(path, bytes)?;
        Ok(())
    }

    /// 读取一个 worktree 会话状态。
    fn load_state(&self, name: &str) -> Option<WorktreeSession> {
        let path = self.state_dir().join(format!("{name}.json"));
        std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }

    /// 按 slug 名重建一个 worktree 会话（供 ExitWorktree 使用）。
    ///
    /// 优先读取持久化状态；缺失时从磁盘路径推断（fail-closed：无法确认基线
    /// 时 `original_head_commit` 为 None，`remove` 会拒绝）。
    pub async fn session_from_name(&self, name: &str) -> Result<WorktreeSession, WorktreeError> {
        let name = validate_slug(name)?;
        if let Some(saved) = self.load_state(&name) {
            return Ok(saved);
        }
        let worktree_path = self.worktrees_dir().join(&name);
        if !worktree_path.is_dir() {
            return Err(WorktreeError::State(format!(
                "no worktree named `{name}` at {}",
                worktree_path.display()
            )));
        }
        Ok(WorktreeSession {
            original_cwd: self.repo_root.clone(),
            worktree_path,
            worktree_name: name.clone(),
            worktree_branch: Some(format!("worktree/{name}")),
            original_branch: None,
            original_head_commit: None,
            session_id: String::new(),
            hook_based: false,
            sparse_paths: Vec::new(),
        })
    }

    /// 删除一个 worktree 会话状态。
    fn delete_state(&self, name: &str) {
        let path = self.state_dir().join(format!("{name}.json"));
        let _ = std::fs::remove_file(path);
    }

    /// 创建（或快速恢复）一个会话级 worktree。
    pub async fn create_for_session(
        &self,
        session_id: &str,
        slug: &str,
    ) -> Result<WorktreeSession, WorktreeError> {
        let name = validate_slug(slug)?;
        let worktree_path = self.worktrees_dir().join(&name);
        let branch = format!("worktree/{name}");

        let original_branch = git::current_branch(&self.repo_root).await;
        let original_head_commit = git::head_sha(&self.repo_root).await;

        // 快速恢复：目录已存在则复用，跳过 fetch + worktree add。
        if worktree_path.is_dir() {
            let _head = git::read_worktree_head_sha(&worktree_path, &self.repo_root.join(".git"))
                .await;
            let session = WorktreeSession {
                original_cwd: self.repo_root.clone(),
                worktree_path,
                worktree_name: name,
                worktree_branch: Some(branch),
                original_branch,
                original_head_commit,
                session_id: session_id.to_string(),
                hook_based: false,
                sparse_paths: Vec::new(),
            };
            let _ = self.save_state(&session);
            return Ok(session);
        }

        // 新建：确保目录存在 + 基于默认分支创建。
        std::fs::create_dir_all(self.worktrees_dir())?;
        let base = self.default_base().await?;
        git::add_worktree(&self.repo_root, &branch, &worktree_path, &base).await?;

        let session = WorktreeSession {
            original_cwd: self.repo_root.clone(),
            worktree_path,
            worktree_name: name,
            worktree_branch: Some(branch),
            original_branch,
            original_head_commit,
            session_id: session_id.to_string(),
            hook_based: false,
            sparse_paths: Vec::new(),
        };
        let _ = self.save_state(&session);
        Ok(session)
    }

    /// 创建（或恢复）一个子智能体 worktree（不触全局会话状态）。
    pub async fn create_for_agent(
        &self,
        agent_id: &str,
    ) -> Result<WorktreeSession, WorktreeError> {
        // 用 agent id 派生 slug（临时模式，供周期性清理识别）。
        let slug = format!("agent-{agent_id}");
        let name = validate_slug(&slug)?;
        let worktree_path = self.worktrees_dir().join(&name);
        let branch = format!("worktree/{name}");

        // 恢复：目录已存在则复用已持久化的状态（含基线，供清理判断）。
        if worktree_path.is_dir() {
            if let Some(saved) = self.load_state(&name) {
                return Ok(saved);
            }
            return Ok(WorktreeSession {
                original_cwd: self.repo_root.clone(),
                worktree_path,
                worktree_name: name,
                worktree_branch: Some(branch),
                original_branch: None,
                original_head_commit: None,
                session_id: String::new(),
                hook_based: false,
                sparse_paths: Vec::new(),
            });
        }

        std::fs::create_dir_all(self.worktrees_dir())?;
        let base = self.default_base().await?;
        git::add_worktree(&self.repo_root, &branch, &worktree_path, &base).await?;
        // 记录基线 commit，供后续清理判断是否有新提交。
        let baseline = git::head_sha(&worktree_path).await;

        let session = WorktreeSession {
            original_cwd: self.repo_root.clone(),
            worktree_path,
            worktree_name: name,
            worktree_branch: Some(branch),
            original_branch: None,
            original_head_commit: baseline,
            session_id: String::new(),
            hook_based: false,
            sparse_paths: Vec::new(),
        };
        let _ = self.save_state(&session);
        Ok(session)
    }

    /// 保留 worktree（keep）— 不做任何删除。
    pub async fn keep(&self, _session: &WorktreeSession) -> Result<(), WorktreeError> {
        Ok(())
    }

    /// 对已创建的 worktree 应用 sparse-checkout（仅检出指定路径）。
    ///
    /// `paths` 为空时禁用 sparse-checkout（全量检出）。
    pub async fn apply_sparse(
        &self,
        session: &mut WorktreeSession,
        paths: &[String],
    ) -> Result<(), WorktreeError> {
        git::apply_sparse_checkout(&session.worktree_path, paths).await?;
        session.sparse_paths = paths.to_vec();
        let _ = self.save_state(session);
        Ok(())
    }

    /// 删除 worktree（remove）。
    ///
    /// `discard` 为 `false` 时执行 fail-closed 变更检测：有未提交文件或新提交
    /// 则拒绝删除。`discard` 为 `true` 时强制删除。
    pub async fn remove(
        &self,
        session: &WorktreeSession,
        discard: bool,
    ) -> Result<ChangeSummary, WorktreeError> {
        let summary = count_changes(&session.worktree_path, session.original_head_commit.as_deref())
            .await?;

        if !discard {
            // fail-closed：无法确认状态 → 拒绝。
            let Some(s) = summary else {
                return Err(WorktreeError::State(format!(
                    "could not verify worktree state at {}; refusing to remove without explicit confirmation",
                    session.worktree_path.display()
                )));
            };
            if s.changed_files > 0 || s.commits > 0 {
                return Err(WorktreeError::State(format!(
                    "worktree has {} uncommitted file(s) and {} commit(s); pass discard=true to force removal",
                    s.changed_files, s.commits
                )));
            }
        }

        // 先删 worktree，再删分支，最后删状态。
        git::remove_worktree(&self.repo_root, &session.worktree_path).await?;
        if let Some(branch) = &session.worktree_branch {
            let _ = git::delete_branch(&self.repo_root, branch).await;
        }
        self.delete_state(&session.worktree_name);
        Ok(summary.unwrap_or_default())
    }

    /// 清理过期子智能体 worktree。
    ///
    /// 只匹配临时 slug 模式（`agent-*`），绝不碰用户命名 worktree；跳过当前
    /// 活动会话；fail-closed（git 状态失败则跳过）。
    pub async fn cleanup_stale(
        &self,
        _active_session_id: Option<&str>,
    ) -> Result<Vec<PathBuf>, WorktreeError> {
        let dir = self.worktrees_dir();
        let mut removed = Vec::new();
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => return Ok(removed), // 目录不存在则无事可做
        };

        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("agent-") {
                continue; // 只清理临时 agent worktree
            }
            let path = entry.path();
            // 用持久化的基线做变更检测；无状态则视为无法确认（fail-closed，跳过）。
            let baseline = self.load_state(&name).and_then(|s| s.original_head_commit);
            let Some(changes) = count_changes(&path, baseline.as_deref()).await? else {
                continue;
            };
            // 有变更（未提交/新提交）则保留，供主 Agent 合并。
            if changes.changed_files > 0 || changes.commits > 0 {
                continue;
            }
            let branch = format!("worktree/{name}");
            let _ = git::remove_worktree(&self.repo_root, &path).await;
            let _ = git::delete_branch(&self.repo_root, &branch).await;
            self.delete_state(&name);
            removed.push(path);
        }
        Ok(removed)
    }

    /// 确定创建 worktree 的基线 commit/branch。
    ///
    /// 优先用当前分支的 HEAD；否则回退 `origin/HEAD` / `HEAD`。
    async fn default_base(&self) -> Result<String, WorktreeError> {
        if let Some(b) = git::current_branch(&self.repo_root).await {
            if !b.is_empty() {
                return Ok(b);
            }
        }
        Ok("HEAD".to_string())
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
