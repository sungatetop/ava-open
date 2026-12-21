//! git 子进程封装 — worktree 的底层操作。
//!
//! git 交互部分。所有 git 调用都：
//! - 用 `git -C <path>` 传绝对路径（避免依赖进程 cwd）
//! - 统一 pin：`--no-pager`、`-c core.hooksPath=`、`-c credential.helper=`；
//!   环境 `GIT_TERMINAL_PROMPT=0` / `GIT_ASKPASS=''` / `GIT_CONFIG_NOSYSTEM=1` /
//!   `GIT_CONFIG_GLOBAL=<空设备>`（防 hooks / 凭据管理器 / 全局配置注入）
//! - stdin 忽略；输出上限 1 MiB；超时 30s（网络操作 120s），超时 kill 子进程
//! - 失败返回结构化错误（fail-closed 的基础）

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;

use crate::WorktreeError;

/// 默认 git 子进程超时（秒）。
const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// 网络类 git 操作（push / ls-remote）超时（秒）；publish 执行器复用此值。
pub(crate) const NETWORK_TIMEOUT_SECS: u64 = 120;
/// 单条 git 子进程保留的输出上限（字节；超出部分排空丢弃，避免内存失控）。
const OUTPUT_LIMIT: usize = 1024 * 1024;

/// git 子进程执行结果（已应用 D3 pin）。
#[derive(Debug, Default)]
pub(crate) struct GitOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl GitOutput {
    /// 失败时用于错误文本的输出（超时优先提示，否则 stderr 回落 stdout）。
    pub(crate) fn failure_detail(&self) -> String {
        if self.timed_out {
            return "git command timed out".to_string();
        }
        let stderr = self.stderr.trim();
        if stderr.is_empty() {
            self.stdout.clone()
        } else {
            self.stderr.clone()
        }
    }
}

/// 排空管道并只保留前 `OUTPUT_LIMIT` 字节（防止子进程因管道写满阻塞）。
async fn drain_limited<R>(pipe: Option<R>) -> Vec<u8>
where
    R: AsyncReadExt + Unpin + Send + 'static,
{
    let Some(mut reader) = pipe else {
        return Vec::new();
    };
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if kept.len() < OUTPUT_LIMIT {
                    let take = (OUTPUT_LIMIT - kept.len()).min(n);
                    kept.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
    kept
}

/// 等待受限读取任务结束（任务被取消/panic 时返回空）。
async fn join_bytes(task: tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
    task.await.unwrap_or_default()
}

/// 运行一个 git 命令（已应用 D3 pin），返回退出码与受限输出。
///
/// 不抛错（除 spawn/IO 失败外）：git 退出非零或超时时返回结果，由调用方决定
/// fail-open / fail-closed。
pub(crate) async fn run_git(
    args: &[&str],
    cwd: &Path,
    timeout_secs: u64,
) -> Result<GitOutput, WorktreeError> {
    let null_device = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "--no-pager",
        "-c",
        "core.hooksPath=",
        "-c",
        "credential.helper=",
    ])
    .args(args)
    .current_dir(cwd)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_ASKPASS", "")
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env("GIT_CONFIG_GLOBAL", null_device)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    #[cfg(unix)]
    {
        // 独立进程组：超时 kill 降级为整组终止，避免子进程残留。
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(WorktreeError::Io)?;
    let stdout_task = tokio::spawn(drain_limited(child.stdout.take()));
    let stderr_task = tokio::spawn(drain_limited(child.stderr.take()));
    let wait = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await;
    let status = match wait {
        Ok(res) => res.map_err(WorktreeError::Io)?,
        Err(_) => {
            let _ = child.kill().await;
            stdout_task.abort();
            stderr_task.abort();
            return Ok(GitOutput {
                code: -1,
                timed_out: true,
                ..GitOutput::default()
            });
        }
    };
    let stdout = join_bytes(stdout_task).await;
    let stderr = join_bytes(stderr_task).await;
    Ok(GitOutput {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        timed_out: false,
    })
}

/// 默认超时（30s）的 git 执行入口。
pub(crate) async fn git(args: &[&str], cwd: &Path) -> Result<GitOutput, WorktreeError> {
    run_git(args, cwd, DEFAULT_TIMEOUT_SECS).await
}

/// 查找主仓库根目录（`git rev-parse --show-toplevel`）。
///
/// 若当前已在 worktree 内，返回主仓库根（而非 worktree 根）——确保 worktree
/// 永远落在主仓库的 `.agents/worktrees/`，避免嵌套。
pub async fn find_canonical_git_root(start: &Path) -> Result<std::path::PathBuf, WorktreeError> {
    let out = git(&["rev-parse", "--show-toplevel"], start).await?;
    if out.code != 0 {
        return Err(WorktreeError::NotARepository(start.display().to_string()));
    }
    Ok(std::path::PathBuf::from(out.stdout.trim()))
}

/// 读取 worktree 的 `.git` 指针文件获取 HEAD SHA（无子进程，快速恢复用）。
///
/// worktree 目录下的 `.git` 是一个文本文件，内容形如：
/// `gitdir: /path/to/main/.git/worktrees/<name>`
/// 该文件本身不含 HEAD SHA；HEAD SHA 需再读
/// `<main>/.git/worktrees/<name>/HEAD`。这里读取该 HEAD 文件。
///
/// 返回 `Ok(None)` 表示不是 worktree 或读取失败（调用方据此决定走新建路径）。
pub async fn read_worktree_head_sha(
    worktree_path: &Path,
    main_git_dir: &Path,
) -> Option<String> {
    // worktree 的 .git 是文本指针文件。
    let dotgit = worktree_path.join(".git");
    let content = std::fs::read_to_string(&dotgit).ok()?;
    let gitdir = content.trim().strip_prefix("gitdir:")?.trim();
    let head_file = Path::new(gitdir).join("HEAD");
    let head = std::fs::read_to_string(&head_file).ok()?;
    let head = head.trim();
    // 分离式 HEAD 形如 `ref: refs/heads/worktree/<slug>`，需解析引用。
    if let Some(prefix) = head.strip_prefix("ref: ") {
        let ref_file = Path::new(gitdir).join(prefix);
        return std::fs::read_to_string(&ref_file).ok().map(|s| s.trim().to_string());
    }
    // 分离式 HEAD 是完整 SHA。
    if head.len() == 40 {
        return Some(head.to_string());
    }
    let _ = main_git_dir;
    None
}

/// 创建（或重置）一个 worktree 分支。
///
/// 用 `-B` 而非 `-b`：若分支已存在则重置，省一个 `git branch -D` 子进程。
/// `base` 为要基于的 commit/branch（如 `origin/main`）。
pub async fn add_worktree(
    repo_root: &Path,
    branch: &str,
    path: &Path,
    base: &str,
) -> Result<(), WorktreeError> {
    let out = git(
        &[
            "-C",
            repo_root.to_str().unwrap_or(""),
            "worktree",
            "add",
            "-B",
            branch,
            path.to_str().unwrap_or(""),
            base,
        ],
        repo_root,
    )
    .await?;
    if out.code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "worktree add".into(),
            stderr: out.failure_detail(),
        });
    }
    Ok(())
}

/// 删除 worktree 目录（`git worktree remove --force`）。
pub async fn remove_worktree(repo_root: &Path, path: &Path) -> Result<(), WorktreeError> {
    let out = git(
        &[
            "-C",
            repo_root.to_str().unwrap_or(""),
            "worktree",
            "remove",
            "--force",
            path.to_str().unwrap_or(""),
        ],
        repo_root,
    )
    .await?;
    if out.code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "worktree remove".into(),
            stderr: out.failure_detail(),
        });
    }
    Ok(())
}

/// 删除分支（`git branch -D`）。
pub async fn delete_branch(repo_root: &Path, branch: &str) -> Result<(), WorktreeError> {
    let out = git(
        &["-C", repo_root.to_str().unwrap_or(""), "branch", "-D", branch],
        repo_root,
    )
    .await?;
    if out.code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "branch -D".into(),
            stderr: out.failure_detail(),
        });
    }
    Ok(())
}

/// `git status --porcelain` — 未提交文件数（fail-closed：失败返回 None）。
pub async fn status_porcelain(worktree_path: &Path) -> Option<usize> {
    let out = git(&["status", "--porcelain"], worktree_path).await.ok()?;
    if out.code != 0 {
        return None;
    }
    Some(out.stdout.lines().filter(|l| !l.trim().is_empty()).count())
}

/// `git rev-list --count <base>..HEAD` — 新提交数（fail-closed：失败返回 None）。
pub async fn rev_list_count(worktree_path: &Path, base: &str) -> Option<usize> {
    let out = git(
        &["rev-list", "--count", &format!("{base}..HEAD")],
        worktree_path,
    )
    .await
    .ok()?;
    if out.code != 0 {
        return None;
    }
    out.stdout.trim().parse::<usize>().ok()
}

/// 当前分支名（`git branch --show-current`）。
pub async fn current_branch(worktree_path: &Path) -> Option<String> {
    let out = git(&["branch", "--show-current"], worktree_path).await.ok()?;
    if out.code != 0 {
        return None;
    }
    let b = out.stdout.trim().to_string();
    if b.is_empty() {
        None
    } else {
        Some(b)
    }
}

/// 当前 HEAD commit SHA（`git rev-parse HEAD`）。
pub async fn head_sha(worktree_path: &Path) -> Option<String> {
    let out = git(&["rev-parse", "HEAD"], worktree_path).await.ok()?;
    if out.code != 0 {
        return None;
    }
    let sha = out.stdout.trim().to_string();
    if sha.is_empty() {
        None
    } else {
        Some(sha)
    }
}

/// 应用 sparse-checkout：仅检出 `paths` 指定的路径（其余不落盘）。
///
/// 支持 git sparse-checkout，用于大仓库部分检出。会依次：
/// 1. `git sparse-checkout init --cone`（初始化 cone 模式）
/// 2. `git sparse-checkout set <paths...>`（设置要检出的路径）
///
/// `paths` 为空时等价于全量检出（`git sparse-checkout disable`）。
pub async fn apply_sparse_checkout(
    worktree_path: &Path,
    paths: &[String],
) -> Result<(), WorktreeError> {
    let root = worktree_path.to_str().unwrap_or("");
    if paths.is_empty() {
        let out = git(&["sparse-checkout", "disable"], worktree_path).await?;
        if out.code != 0 {
            return Err(WorktreeError::GitFailed {
                cmd: "sparse-checkout disable".into(),
                stderr: out.failure_detail(),
            });
        }
        return Ok(());
    }

    let out = git(&["sparse-checkout", "init", "--cone"], worktree_path).await?;
    if out.code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "sparse-checkout init".into(),
            stderr: out.failure_detail(),
        });
    }
    // 构造 `git sparse-checkout set <p1> <p2> ...`。
    let mut args = vec!["-C", root, "sparse-checkout", "set"];
    for p in paths {
        args.push(p);
    }
    let out = git(&args, worktree_path).await?;
    if out.code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "sparse-checkout set".into(),
            stderr: out.failure_detail(),
        });
    }
    Ok(())
}
