//! `publish` 模块单元测试（真实 git 子进程 + 本地 bare remote，临时目录随测清理）。

use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_srvpub_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(dir: &Path) {
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.email", "test@example.com"]);
    git_ok(dir, &["config", "user.name", "Test"]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("README.md"), "# repo\n").unwrap();
    git_ok(dir, &["add", "."]);
    git_ok(dir, &["commit", "-q", "-m", "init"]);
}

fn init_repo_with_remote(base: &Path) -> (PathBuf, PathBuf) {
    let remote = base.join("remote.git");
    let repo = base.join("repo");
    std::fs::create_dir_all(&remote).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    git_ok(&remote, &["init", "--bare", "-q", "-b", "main"]);
    init_repo(&repo);
    git_ok(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git_ok(&repo, &["push", "-q", "origin", "main"]);
    (repo, remote)
}

fn add_worktree(repo: &Path, name: &str) -> PathBuf {
    let wt = repo.join(".agents").join("worktrees").join(name);
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git_ok(
        repo,
        &[
            "worktree",
            "add",
            "-B",
            &format!("worktree/{name}"),
            wt.to_str().unwrap(),
            "HEAD",
        ],
    );
    wt
}

fn commit_file(dir: &Path, name: &str, content: &str) -> String {
    std::fs::write(dir.join(name), content).unwrap();
    git_ok(dir, &["add", "."]);
    git_ok(dir, &["commit", "-q", "-m", &format!("add {name}")]);
    git_ok(dir, &["rev-parse", "HEAD"])
}

#[test]
fn origin_host_from_url_parses_common_forms() {
    assert_eq!(
        origin_host_from_url("https://github.com/owner/repo.git"),
        Some("github.com".to_string())
    );
    assert_eq!(
        origin_host_from_url("https://user@GitHub.com:443/owner/repo.git"),
        Some("github.com".to_string())
    );
    assert_eq!(
        origin_host_from_url("http://gitlab.example.com:8080/group/repo"),
        Some("gitlab.example.com".to_string())
    );
    assert_eq!(
        origin_host_from_url("ssh://git@ssh.example.com:2222/org/repo.git"),
        Some("ssh.example.com".to_string())
    );
    assert_eq!(
        origin_host_from_url("git@github.com:owner/repo.git"),
        Some("github.com".to_string())
    );
    // 本地路径与 Windows 盘符不视为 host。
    assert_eq!(origin_host_from_url("C:\\repos\\remote.git"), None);
    assert_eq!(origin_host_from_url("/tmp/remote.git"), None);
    assert_eq!(origin_host_from_url("file:///tmp/remote.git"), None);
    assert_eq!(origin_host_from_url(""), None);
}

#[test]
fn credential_for_host_uses_github_convention() {
    assert_eq!(
        credential_for_host("github.com", "tok").host(),
        "github.com"
    );
    assert_eq!(
        credential_for_host("gitlab.example.com", "tok").host(),
        "gitlab.example.com"
    );
}

#[test]
fn resolve_worktree_repo_validates_layout_and_boundaries() {
    let base = tmpdir("layout");
    let (repo, _remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "valid-slug");

    let (repo_root, canon_wt) = resolve_worktree_repo(wt.to_str().unwrap()).unwrap();
    assert_eq!(
        repo_root,
        strip_verbatim_prefix(repo.canonicalize().unwrap())
    );
    assert_eq!(canon_wt, strip_verbatim_prefix(wt.canonicalize().unwrap()));

    assert!(matches!(
        resolve_worktree_repo("relative/path"),
        Err(PublishError::InvalidWorktreePath(_))
    ));
    assert!(matches!(
        resolve_worktree_repo(&format!("{}/../outside", wt.display())),
        Err(PublishError::InvalidWorktreePath(_))
    ));
    let not_worktree = base.join("plain-dir");
    std::fs::create_dir_all(&not_worktree).unwrap();
    assert!(matches!(
        resolve_worktree_repo(not_worktree.to_str().unwrap()),
        Err(PublishError::InvalidWorktreePath(_))
    ));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn write_and_list_receipts_roundtrip_without_tmp_leftover() {
    let base = tmpdir("receipt");
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let receipt = PublishReceipt {
        op_id: "20261220T000000Z-aaaa".to_string(),
        timestamp: "2026-12-20T00:00:00Z".to_string(),
        repo_root: repo.display().to_string(),
        worktree_path: repo.join(".agents/worktrees/x").display().to_string(),
        branch: "worktree/x".to_string(),
        expected_head: None,
        credential_host: "github.com".to_string(),
        outcome: PublishReceiptOutcome::Published {
            observed_head: "a".repeat(40),
        },
    };
    let path = write_receipt(&repo, &receipt).unwrap();
    assert!(path.exists());
    assert!(path.extension().and_then(|e| e.to_str()) == Some("json"));
    let dir = receipts_dir(&repo);
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "不应残留 tmp 文件");
    assert_eq!(list_receipts(&repo).unwrap(), vec![receipt]);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn missing_credential_reports_git_key_without_calling_lookup_twice() {
    let base = tmpdir("missing");
    let (repo, _remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "missing");
    git_ok(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    let req = PublishRequest {
        worktree_path: wt.to_string_lossy().to_string(),
        branch: "worktree/missing".to_string(),
        expected_head: None,
    };
    let err = publish_with_token_lookup(&req, |_key| None).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "missing credential `git:github.com` in secrets store"
    );
    // 前置错误不落收据。
    assert!(list_receipts(&repo).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn local_path_origin_is_reported_as_origin_host_error() {
    let base = tmpdir("localorigin");
    let (repo, _remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "localorigin");
    let req = PublishRequest {
        worktree_path: wt.to_string_lossy().to_string(),
        branch: "worktree/localorigin".to_string(),
        expected_head: None,
    };
    let err = publish_with_token_lookup(&req, |_key| Some("tok".to_string()))
        .await
        .unwrap_err();
    assert!(matches!(err, PublishError::OriginHost(_)));
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn publish_success_writes_receipt_and_never_leaks_token() {
    let base = tmpdir("success");
    let (repo, remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "fix-auth");
    let head = commit_file(&wt, "fix.txt", "hello\n");
    let token = "ghp_server_token_must_not_leak";

    let (receipt, path) = publish_resolved(
        &repo,
        &wt,
        "worktree/fix-auth",
        "github.com",
        token,
        /*expected_head*/ None,
        /*timeout_override_secs*/ None,
    )
    .await
    .unwrap();

    assert_eq!(
        receipt.outcome,
        PublishReceiptOutcome::Published {
            observed_head: head.clone()
        }
    );
    assert_eq!(receipt.credential_host, "github.com");
    assert!(path.exists());
    let json = std::fs::read_to_string(&path).unwrap();
    assert!(!json.contains(token), "收据文本不应含凭据：{json}");
    // 远端 tip 与本地 head 一致。
    assert_eq!(
        git_ok(&remote, &["rev-parse", "refs/heads/worktree/fix-auth"]),
        head
    );
    assert_eq!(list_receipts(&repo).unwrap(), vec![receipt]);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn expected_head_mismatch_rejects_and_leaves_remote_unchanged() {
    let base = tmpdir("lease");
    let (repo, remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "lease-check");
    let first_head = commit_file(&wt, "a.txt", "a\n");
    let (_, _) = publish_resolved(
        &repo,
        &wt,
        "worktree/lease-check",
        "github.com",
        "tok-1",
        /*expected_head*/ None,
        /*timeout_override_secs*/ None,
    )
    .await
    .unwrap();
    let second_head = commit_file(&wt, "b.txt", "b\n");
    assert_ne!(first_head, second_head);

    let wrong = "0".repeat(40);
    let (receipt, _) = publish_resolved(
        &repo,
        &wt,
        "worktree/lease-check",
        "github.com",
        "tok-1",
        /*expected_head*/ Some(&wrong),
        /*timeout_override_secs*/ None,
    )
    .await
    .unwrap();
    match receipt.outcome {
        PublishReceiptOutcome::Rejected { reason } => {
            assert_eq!(reason, ReceiptRejection::LeaseMismatch);
        }
        other => panic!("应 Rejected(LeaseMismatch)，实际：{other:?}"),
    }
    // 远端 tip 未被改动，且收据已落盘。
    assert_eq!(
        git_ok(&remote, &["rev-parse", "refs/heads/worktree/lease-check"]),
        first_head
    );
    assert_eq!(list_receipts(&repo).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unreachable_remote_records_unknown_receipt() {
    let base = tmpdir("unknown");
    let (repo, _remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "unknown");
    commit_file(&wt, "a.txt", "a\n");
    git_ok(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "http://127.0.0.1:1/never.git",
        ],
    );
    let req = PublishRequest {
        worktree_path: wt.to_string_lossy().to_string(),
        branch: "worktree/unknown".to_string(),
        expected_head: None,
    };
    let token = "ghp_unknown_path_token";
    let (receipt, _) =
        publish_with_token_lookup(&req, |key| (key == "git:127.0.0.1").then(|| token.to_string()))
            .await
            .unwrap();
    assert_eq!(receipt.outcome, PublishReceiptOutcome::Unknown);
    assert_eq!(receipt.credential_host, "127.0.0.1");
    let receipts = list_receipts(&repo).unwrap();
    assert_eq!(receipts, vec![receipt]);
    let json = serde_json::to_string(&receipts).unwrap();
    assert!(!json.contains(token));
    let _ = std::fs::remove_dir_all(&base);
}
