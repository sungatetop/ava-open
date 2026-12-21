//! `manager` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::process::Command;

/// 初始化一个临时 git 仓库并提交初始文件。
fn init_repo(dir: &Path) {
    Command::new("git").args(["init", "-q", "-b", "main"]).current_dir(dir).status().unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(dir)
        .status()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(dir)
        .status()
        .unwrap();
    std::fs::write(dir.join("README.md"), "# repo\n").unwrap();
    Command::new("git").args(["add", "."]).current_dir(dir).status().unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(dir)
        .status()
        .unwrap();
}

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_wt_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 返回 git 认定的仓库根，与实现侧 `find_canonical_git_root` 同源。
///
/// CI 环境 temp 目录常带符号链接（macOS `/var` → `/private/var`）或 8.3 短名
/// （Windows `RUNNER~1`），而 git 顶层输出为规范真实路径；路径相等断言必须
/// 以 git 输出为基准，不能用 `std::env::temp_dir()` 的原始形式。
fn git_toplevel(dir: &Path) -> PathBuf {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "git rev-parse 失败于 {}", dir.display());
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

#[tokio::test]
async fn create_session_worktree() {
    let dir = tmpdir("session");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    let ws = mgr.create_for_session("s1", "fix-auth").await.unwrap();
    assert_eq!(ws.worktree_name, "fix-auth");
    assert_eq!(ws.worktree_branch.as_deref(), Some("worktree/fix-auth"));
    assert!(ws.worktree_path.is_dir());
    assert_eq!(ws.session_id, "s1");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn create_agent_worktree_and_cleanup() {
    let dir = tmpdir("agent");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    let ws = mgr.create_for_agent("abc1234").await.unwrap();
    assert!(ws.worktree_path.is_dir());
    assert!(ws.worktree_name.starts_with("agent-"));

    // 无变更 → 清理应移除。
    let removed = mgr.cleanup_stale(None).await.unwrap();
    assert_eq!(removed.len(), 1);
    assert!(!ws.worktree_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn remove_refuses_when_changes_without_discard() {
    let dir = tmpdir("refuse");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    let ws = mgr.create_for_session("s1", "dirty").await.unwrap();
    // 在 worktree 中产生未提交变更。
    std::fs::write(ws.worktree_path.join("dirty.txt"), "x").unwrap();

    let err = mgr.remove(&ws, false).await.unwrap_err();
    assert!(err.to_string().contains("discard=true"));

    // discard=true 强制删除成功。
    mgr.remove(&ws, true).await.unwrap();
    assert!(!ws.worktree_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn remove_clean_worktree_without_discard() {
    let dir = tmpdir("clean");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    let ws = mgr.create_for_session("s1", "clean").await.unwrap();
    mgr.remove(&ws, false).await.unwrap();
    assert!(!ws.worktree_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn resume_session_from_state() {
    let dir = tmpdir("resume");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();

    // 创建会话 worktree（持久化状态）。
    let ws = mgr.create_for_session("s1", "resume-me").await.unwrap();
    let path = ws.worktree_path.clone();
    let branch = ws.worktree_branch.clone();
    assert!(path.is_dir());

    // 用 session_from_name 恢复状态（模拟 --resume）。
    let restored = mgr.session_from_name("resume-me").await.unwrap();
    assert_eq!(restored.worktree_path, path);
    assert_eq!(restored.worktree_branch, branch);
    assert_eq!(restored.session_id, "s1");
    assert!(restored.original_head_commit.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn fast_resume_reuses_existing_directory() {
    let dir = tmpdir("fast");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();

    // 首次创建。
    let ws1 = mgr.create_for_session("s1", "fast-resume").await.unwrap();
    let path = ws1.worktree_path.clone();
    assert!(path.is_dir());

    // 第二次同 slug：走快速恢复分支，目录复用且不报错。
    let ws2 = mgr.create_for_session("s2", "fast-resume").await.unwrap();
    assert_eq!(ws2.worktree_path, path);
    assert!(ws2.worktree_path.is_dir());

    // 两个会话指向同一目录，可正常删除。
    mgr.remove(&ws2, false).await.unwrap();
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn sparse_checkout_limits_checked_out_paths() {
    let dir = tmpdir("sparse");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    init_repo(&dir);
    // 提交两个目录下的文件（init_repo 只提交了 README，补两个文件）。
    std::fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(dir.join("docs").join("guide.md"), "# guide\n").unwrap();
    Command::new("git").args(["add", "."]).current_dir(&dir).status().unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "add src and docs"])
        .current_dir(&dir)
        .status()
        .unwrap();

    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    let mut ws = mgr.create_for_session("s1", "sparse").await.unwrap();
    // 只检出 src/。
    mgr.apply_sparse(&mut ws, &["src".to_string()]).await.unwrap();
    assert_eq!(ws.sparse_paths, vec!["src".to_string()]);

    // src 已检出，docs 未被检出。
    assert!(ws.worktree_path.join("src").join("main.rs").exists());
    assert!(!ws.worktree_path.join("docs").exists());

    // 状态已持久化。
    let restored = mgr.session_from_name("sparse").await.unwrap();
    assert_eq!(restored.sparse_paths, vec!["src".to_string()]);

    mgr.remove(&ws, false).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn agents_layout_pools_gitignored() {
    let dir = tmpdir("agents_layout");
    init_repo(&dir);
    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    assert_eq!(WORKTREES_DIR, ".agents/worktrees");
    let root = git_toplevel(&dir);
    assert_eq!(mgr.worktrees_dir(), root.join(".agents").join("worktrees"));

    // 池目录与状态目录均自隐藏：各自 `.gitignore` 内容为 `*`。
    for sub in [".agents/worktrees", ".agents/worktree-state"] {
        let pool = dir.join(sub);
        assert!(pool.is_dir(), "{sub} 应存在");
        assert_eq!(
            std::fs::read_to_string(pool.join(".gitignore")).unwrap().trim(),
            "*"
        );
    }

    // 创建/保存状态后，主仓 `git status --porcelain` 不含 `.agents/` 条目。
    let ws = mgr.create_for_session("s1", "ignored-pool").await.unwrap();
    assert_eq!(
        ws.worktree_path,
        root.join(".agents").join("worktrees").join("ignored-pool")
    );
    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(
        !status.contains(".agents/"),
        "`.agents/` 不应出现在 git status：{status}"
    );

    mgr.remove(&ws, false).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn legacy_claude_layout_is_detected_not_migrated() {
    let dir = tmpdir("legacy_layout");
    init_repo(&dir);
    std::fs::create_dir_all(dir.join(".claude").join("worktrees")).unwrap();
    std::fs::create_dir_all(dir.join(".claude").join("worktree-state")).unwrap();

    let mgr = WorktreeManager::discover(&dir).await.unwrap();
    // 新池仍初始化，旧目录原样保留（不自动迁移）。
    assert!(dir.join(".agents/worktrees/.gitignore").is_file());
    assert!(dir.join(".claude/worktrees").is_dir());
    assert!(dir.join(".claude/worktree-state").is_dir());
    let legacy = mgr.legacy_layout_present();
    assert_eq!(legacy.len(), 2);
    let root = git_toplevel(&dir);
    assert!(legacy.contains(&root.join(".claude/worktrees")));
    assert!(legacy.contains(&root.join(".claude/worktree-state")));

    // 旧池中无变更的 agent worktree 由 cleanup_stale 兜底清理（基线读旧状态）。
    // 固定 autocrlf=false：pin 下的 `git status` 不读全局配置，避免换行转换误判为变更。
    let _ = Command::new("git")
        .args(["config", "core.autocrlf", "false"])
        .current_dir(&dir)
        .status()
        .unwrap();
    let legacy_pool = root.join(".claude/worktrees");
    let legacy_wt = legacy_pool.join("agent-legacy1");
    let out = Command::new("git")
        .args([
            "worktree",
            "add",
            "-B",
            "worktree/agent-legacy1",
            legacy_wt.to_str().unwrap(),
            "HEAD",
        ])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
    std::fs::write(
        dir.join(".claude/worktree-state/agent-legacy1.json"),
        serde_json::to_vec(&WorktreeSession {
            worktree_path: legacy_wt.clone(),
            worktree_name: "agent-legacy1".into(),
            worktree_branch: Some("worktree/agent-legacy1".into()),
            original_head_commit: Some(head),
            ..WorktreeSession::default()
        })
        .unwrap(),
    )
    .unwrap();

    let removed = mgr.cleanup_stale(None).await.unwrap();
    assert!(
        removed.contains(&legacy_wt),
        "旧池无变更 agent worktree 应被清理：{removed:?}"
    );
    assert!(!legacy_wt.exists());
    assert!(!dir.join(".claude/worktree-state/agent-legacy1.json").exists());

    let _ = std::fs::remove_dir_all(&dir);
}
