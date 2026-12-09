//! Git 审查（Review）服务：为 ava-app 提供 git 状态/差异/提交等只读审查能力。
//!
//! 在 Canvas 中打开「审查」标签，展示工作区 git 状态、
//! 暂存/未暂存差异、最近提交。本服务不依赖 tauri，作为 ava-server 的纯 Rust 模块，
//! 供 `/v1/git/*` 端点使用。
//!
//! 实现说明：通过 `tokio::process::Command` 调用系统 `git` 二进制，在指定工作区
//! 目录下执行只读 git 命令。若目录非 git 仓库，返回空状态而非报错。

use std::path::PathBuf;

use serde_json::{json, Value};

fn git() -> &'static str {
    if cfg!(windows) {
        "git.exe"
    } else {
        "git"
    }
}

/// 在 `cwd` 下执行只读 git 命令并返回 stdout（失败转 Err；非 git 仓库等场景
/// 返回 Ok("")）。`session_run::changes` 快照对比复用同一入口。
pub(crate) async fn run_git(cwd: &PathBuf, args: &[&str]) -> Result<String, String> {
    let output = tokio::process::Command::new(git())
        .args(args)
        .current_dir(cwd)
        .output()
        .await
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).to_string();
        // 非 git 仓库等场景视为空结果。
        if err.to_lowercase().contains("not a git repository")
            || err.to_lowercase().contains("not recognized")
        {
            return Ok(String::new());
        }
        return Err(err);
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// 解析 `git status --porcelain` 输出为结构化条目。
fn parse_status(porcelain: &str) -> Vec<Value> {
    porcelain
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (status, path) = if l.len() >= 4 {
                (&l[..2], &l[3..])
            } else {
                ("??", l)
            };
            let xy: Vec<char> = status.chars().collect();
            let index = xy.first().copied().unwrap_or(' ').to_string();
            let worktree = xy.get(1).copied().unwrap_or(' ').to_string();
            json!({
                "status": status,
                "index": index,
                "worktree": worktree,
                "path": path.trim_start_matches('"').trim_end_matches('"'),
            })
        })
        .collect()
}

/// Git 服务：封装只读 git 审查命令。
pub struct GitService {}

impl Default for GitService {
    fn default() -> Self {
        Self::new()
    }
}

impl GitService {
    pub fn new() -> Self {
        Self {}
    }

    /// 判断目录是否位于 git 仓库内（`git rev-parse --git-dir` 成功即视为仓库）。
    async fn is_repo(&self, cwd: &PathBuf) -> bool {
        run_git(cwd, &["rev-parse", "--git-dir"])
            .await
            .map(|out| !out.trim().is_empty())
            .unwrap_or(false)
    }

    /// 工作区 git 状态（含分支、变更文件）。
    pub async fn status(&self, cwd: &PathBuf) -> Result<Value, String> {
        let branch = run_git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let porcelain = run_git(cwd, &["status", "--porcelain"]).await?;
        let changed = parse_status(&porcelain);
        Ok(json!({
            "branch": branch.trim(),
            "isRepo": !porcelain.is_empty() || !branch.trim().is_empty(),
            "changes": changed,
        }))
    }

    /// 工作区差异（未暂存 + 暂存）。非 git 仓库时返回空差异，避免 git 回退到
    /// `--no-index` 模式报 `--cached` 等未知选项错误。
    pub async fn diff(&self, cwd: &PathBuf) -> Result<Value, String> {
        if !self.is_repo(cwd).await {
            return Ok(json!({ "unstaged": "", "staged": "" }));
        }
        let unstaged = run_git(cwd, &["diff"]).await?;
        let staged = run_git(cwd, &["diff", "--cached"]).await?;
        Ok(json!({
            "unstaged": unstaged,
            "staged": staged,
        }))
    }

    /// 最近提交记录。非 git 仓库时返回空列表。
    pub async fn log(&self, cwd: &PathBuf, limit: usize) -> Result<Value, String> {
        if !self.is_repo(cwd).await {
            return Ok(json!({ "commits": [] }));
        }
        let limit = limit.clamp(1, 100);
        let out = run_git(
            cwd,
            &[
                "log",
                "--oneline",
                "-n",
                &limit.to_string(),
                "--pretty=format:%h%x09%an%x09%ad%x09%s",
                "--date=short",
            ],
        )
        .await?;
        let commits: Vec<Value> = out
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let mut parts = l.splitn(4, '\t');
                let hash = parts.next().unwrap_or("").to_string();
                let author = parts.next().unwrap_or("").to_string();
                let date = parts.next().unwrap_or("").to_string();
                let subject = parts.next().unwrap_or("").to_string();
                json!({ "hash": hash, "author": author, "date": date, "subject": subject })
            })
            .collect();
        Ok(json!({ "commits": commits }))
    }
}
