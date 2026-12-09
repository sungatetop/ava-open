//! git 子进程封装 — worktree 的底层操作。
//!
//! git 交互部分。所有 git 调用都：
//! - 用 `git -C <path>` 传绝对路径（避免依赖进程 cwd）
//! - 设置 `GIT_TERMINAL_PROMPT=0` / `GIT_ASKPASS=''` 防止凭据弹窗挂起
//! - stdin 忽略
//! - 失败返回结构化错误（fail-closed 的基础）

use std::path::Path;
use std::process::Stdio;

use crate::WorktreeError;

/// 运行一个 git 命令，返回 (exit_code, stdout)。
///
/// 不抛错：git 退出非零时返回 exit_code，由调用方决定 fail-open / fail-closed。
async fn git(args: &[&str], cwd: &Path) -> Result<(i32, String), WorktreeError> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = cmd.output().await.map_err(WorktreeError::Io)?;
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    Ok((code, stdout))
}

/// 查找主仓库根目录（`git rev-parse --show-toplevel`）。
///
/// 若当前已在 worktree 内，返回主仓库根（而非 worktree 根）——确保 worktree
/// 永远落在主仓库的 `.claude/worktrees/`，避免嵌套。
pub async fn find_canonical_git_root(start: &Path) -> Result<std::path::PathBuf, WorktreeError> {
    let (code, stdout) = git(&["rev-parse", "--show-toplevel"], start).await?;
    if code != 0 {
        return Err(WorktreeError::NotARepository(start.display().to_string()));
    }
    Ok(std::path::PathBuf::from(stdout.trim()))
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
    let (code, stdout) = git(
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
    if code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "worktree add".into(),
            stderr: stdout,
        });
    }
    Ok(())
}

/// 删除 worktree 目录（`git worktree remove --force`）。
pub async fn remove_worktree(repo_root: &Path, path: &Path) -> Result<(), WorktreeError> {
    let (code, stdout) = git(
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
    if code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "worktree remove".into(),
            stderr: stdout,
        });
    }
    Ok(())
}

/// 删除分支（`git branch -D`）。
pub async fn delete_branch(repo_root: &Path, branch: &str) -> Result<(), WorktreeError> {
    let (code, stdout) = git(
        &["-C", repo_root.to_str().unwrap_or(""), "branch", "-D", branch],
        repo_root,
    )
    .await?;
    if code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "branch -D".into(),
            stderr: stdout,
        });
    }
    Ok(())
}

/// `git status --porcelain` — 未提交文件数（fail-closed：失败返回 None）。
pub async fn status_porcelain(worktree_path: &Path) -> Option<usize> {
    let (code, stdout) = git(&["status", "--porcelain"], worktree_path).await.ok()?;
    if code != 0 {
        return None;
    }
    Some(stdout.lines().filter(|l| !l.trim().is_empty()).count())
}

/// `git rev-list --count <base>..HEAD` — 新提交数（fail-closed：失败返回 None）。
pub async fn rev_list_count(worktree_path: &Path, base: &str) -> Option<usize> {
    let (code, stdout) = git(
        &["rev-list", "--count", &format!("{base}..HEAD")],
        worktree_path,
    )
    .await
    .ok()?;
    if code != 0 {
        return None;
    }
    stdout.trim().parse::<usize>().ok()
}

/// 当前分支名（`git branch --show-current`）。
pub async fn current_branch(worktree_path: &Path) -> Option<String> {
    let (code, stdout) = git(&["branch", "--show-current"], worktree_path).await.ok()?;
    if code != 0 {
        return None;
    }
    let b = stdout.trim().to_string();
    if b.is_empty() {
        None
    } else {
        Some(b)
    }
}

/// 当前 HEAD commit SHA（`git rev-parse HEAD`）。
pub async fn head_sha(worktree_path: &Path) -> Option<String> {
    let (code, stdout) = git(&["rev-parse", "HEAD"], worktree_path).await.ok()?;
    if code != 0 {
        return None;
    }
    let sha = stdout.trim().to_string();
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
        let (code, stdout) = git(&["sparse-checkout", "disable"], worktree_path).await?;
        if code != 0 {
            return Err(WorktreeError::GitFailed {
                cmd: "sparse-checkout disable".into(),
                stderr: stdout,
            });
        }
        return Ok(());
    }

    let (code, stdout) = git(&["sparse-checkout", "init", "--cone"], worktree_path).await?;
    if code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "sparse-checkout init".into(),
            stderr: stdout,
        });
    }
    // 构造 `git sparse-checkout set <p1> <p2> ...`。
    let mut args = vec!["-C", root, "sparse-checkout", "set"];
    for p in paths {
        args.push(p);
    }
    let (code, stdout) = git(&args, worktree_path).await?;
    if code != 0 {
        return Err(WorktreeError::GitFailed {
            cmd: "sparse-checkout set".into(),
            stderr: stdout,
        });
    }
    Ok(())
}
