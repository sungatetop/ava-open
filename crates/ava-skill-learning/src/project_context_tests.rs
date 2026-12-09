//! `project_context` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::sync::atomic::AtomicU64;

/// 唯一临时目录（测试结束由调用方清理）。
fn temp_dir(tag: &str, n: u64) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("ava_sl_project_context_{tag}_{}_{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 测试目录序号（进程内唯一）。
fn next_n() -> u64 {
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

fn git(cwd: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("git 应可用");
    assert!(out.status.success(), "git {args:?} 执行失败");
}

#[test]
fn fallback_non_git_uses_workspace_hash_and_skips_registry() {
    let n = next_n();
    let root = temp_dir("fallback_root", n);
    let ws = root.join("ws-a");
    std::fs::create_dir_all(&ws).unwrap();
    let ctx = resolve_project_context(&ws, None, Some(&root));
    assert_eq!(ctx.source, ProjectIdentitySource::Workspace);
    assert_eq!(ctx.identity, None);
    assert_eq!(ctx.project_name, "ws-a");
    assert_eq!(ctx.project_id, workspace_dir_id(&ws));
    // 不同工作区隔离。
    let ws_b = root.join("ws-b");
    std::fs::create_dir_all(&ws_b).unwrap();
    let ctx_b = resolve_project_context(&ws_b, None, Some(&root));
    assert_ne!(ctx.project_id, ctx_b.project_id);
    // fallback 不写注册表。
    assert!(!projects_registry_path(Some(&root)).exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn git_remote_normalizes_and_anchors_shared_id() {
    let n = next_n();
    let root = temp_dir("remote_root", n);
    let a = root.join("clone-a");
    let b = root.join("clone-b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    git(&a, &["init", "-q"]);
    git(&b, &["init", "-q"]);
    git(&a, &["remote", "add", "origin", "https://Example.com/Foo.Bar.GIT"]);
    // 等价 URL 形式（.git 后缀）应归一化为同一身份。
    git(&b, &["remote", "add", "origin", "https://example.com/foo.bar.git"]);

    let ctx_a = resolve_project_context(&a, None, Some(&root));
    assert_eq!(ctx_a.source, ProjectIdentitySource::GitRemote);
    assert_eq!(ctx_a.identity, Some("git-remote:https://example.com/foo.bar".to_string()));
    assert_eq!(ctx_a.project_name, "foo.bar");
    // 首现锚定为当前工作区哈希。
    assert_eq!(ctx_a.project_id, workspace_dir_id(&a));

    // 同 remote 的另一 clone 共享锚定 id（身份归一化忽略大小写/后缀）。
    let ctx_b = resolve_project_context(&b, None, Some(&root));
    assert_eq!(ctx_b.identity, Some("git-remote:https://example.com/foo.bar".to_string()));
    assert_eq!(ctx_b.project_id, ctx_a.project_id);
    assert_eq!(ctx_b.project_name, "foo.bar");

    // 注册表已落盘且记录该身份。
    let registry = read_projects_registry(&projects_registry_path(Some(&root)));
    assert_eq!(registry.projects.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn env_identity_takes_precedence_and_shares_registry() {
    let n = next_n();
    let root = temp_dir("env_root", n);
    let a = root.join("ws-a");
    let b = root.join("ws-b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();

    let ctx_a = resolve_project_context(&a, Some(" /tmp/proj-x "), Some(&root));
    assert_eq!(ctx_a.source, ProjectIdentitySource::ProjectDirEnv);
    assert_eq!(ctx_a.identity, Some("project-dir:/tmp/proj-x".to_string()));
    assert_eq!(ctx_a.project_name, "proj-x");
    assert_eq!(ctx_a.project_id, workspace_dir_id(&a));

    // 同 env 身份的不同工作区复用锚定 id。
    let ctx_b = resolve_project_context(&b, Some("/tmp/proj-x"), Some(&root));
    assert_eq!(ctx_b.project_id, ctx_a.project_id);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn env_overrides_git_remote() {
    let n = next_n();
    let root = temp_dir("env_over_git", n);
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q"]);
    git(&ws, &["remote", "add", "origin", "https://example.com/repo.git"]);
    let ctx = resolve_project_context(&ws, Some("/tmp/proj-y"), Some(&root));
    assert_eq!(ctx.source, ProjectIdentitySource::ProjectDirEnv);
    assert_eq!(ctx.identity, Some("project-dir:/tmp/proj-y".to_string()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn git_root_shares_across_subdirectories() {
    let n = next_n();
    let root = temp_dir("gitroot_root", n);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let sub = repo.join("sub");
    std::fs::create_dir_all(&sub).unwrap();

    let ctx_root = resolve_project_context(&repo, None, Some(&root));
    assert_eq!(ctx_root.source, ProjectIdentitySource::GitRoot);
    assert_eq!(ctx_root.project_name, repo.file_name().unwrap().to_string_lossy());
    assert_eq!(ctx_root.project_id, workspace_dir_id(&repo));

    // 仓库子目录归一到仓库根身份（git toplevel 输出一致 → 同 identity）。
    let ctx_sub = resolve_project_context(&sub, None, Some(&root));
    assert_eq!(ctx_sub.identity, ctx_root.identity);
    assert_eq!(ctx_sub.project_id, ctx_root.project_id);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn corrupt_registry_resets_silently() {
    let n = next_n();
    let root = temp_dir("corrupt_root", n);
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let registry_path = projects_registry_path(Some(&root));
    std::fs::create_dir_all(registry_path.parent().unwrap()).unwrap();
    std::fs::write(&registry_path, "{not json").unwrap();
    let ctx = resolve_project_context(&ws, Some("/tmp/proj-z"), Some(&root));
    assert_eq!(ctx.project_id, workspace_dir_id(&ws));
    // 重置后首现写回合法注册表。
    let registry = read_projects_registry(&registry_path);
    assert_eq!(registry.projects.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn normalize_git_remote_matches_ts_semantics() {
    assert_eq!(
        normalize_git_remote("HTTPS://GitHub.com/Foo/Bar.Git"),
        "https://github.com/foo/bar"
    );
    assert_eq!(normalize_git_remote("git@Host:Foo/Bar.git"), "git@host:foo/bar");
    assert_eq!(normalize_git_remote("C:\\repos\\local"), "c:/repos/local");
    assert_eq!(normalize_git_remote("https://x.com/a///"), "https://x.com/a");
}

#[test]
fn project_name_from_remote_extracts_last_segment() {
    assert_eq!(project_name_from_remote("https://github.com/foo/bar"), "bar");
    assert_eq!(project_name_from_remote("git@host:foo/bar"), "bar");
    assert_eq!(project_name_from_remote("https://x.com/repo"), "repo");
    assert_eq!(project_name_from_remote(""), "project");
}

#[test]
fn workspace_dir_id_matches_transcript_algorithm() {
    // 与 `ava_harness::transcript::project_dir_for` 同算法：dsh 兼容可读键。
    let id = workspace_dir_id(Path::new("/tmp/proj one"));
    assert_eq!(id, "--tmp-proj~0020one--");
    // Windows 盘符与分隔符折叠。
    assert_eq!(workspace_dir_id(Path::new(r"C:\workspace\demo")), "--C-workspace-demo--");
    // verbatim 前缀（canonicalize 产物）剥离，与 transcript 侧行为一致。
    assert_eq!(workspace_dir_id(Path::new(r"\\?\C:\workspace\demo")), "--C-workspace-demo--");
    assert_eq!(workspace_dir_id(Path::new(r"\\?\UNC\server\share")), "--server-share--");
    // 确定性 + 跨路径隔离。
    assert_eq!(id, workspace_dir_id(Path::new("/tmp/proj one")));
    assert_ne!(id, workspace_dir_id(Path::new("/tmp/proj-two")));
}
