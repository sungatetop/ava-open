//! `ava-worktree::publish` 集成测试（本地 bare remote，真实 git 子进程）。

#![allow(clippy::unwrap_used, clippy::expect_used)] // 测试断言与构造失败即 panic 属预期

use std::path::{Path, PathBuf};
use std::process::Command;

use ava_worktree::{HostCredential, PublishInput, PublishOutcome, RejectionReason};
use ava_worktree::validate_publish_branch;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_wt_pub_{name}_{}", std::process::id()));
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
    git_ok(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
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

fn input(repo: &Path, wt: &Path, branch: &str) -> PublishInput {
    PublishInput {
        repo_root: repo.to_path_buf(),
        worktree_path: wt.to_path_buf(),
        branch: branch.to_string(),
        expected_head: None,
        credential: HostCredential::github("ghp_test_token_should_not_leak"),
        timeout_override_secs: None,
    }
}

#[test]
fn validate_publish_branch_rejects_unsafe_names() {
    assert!(validate_publish_branch("worktree/fix-auth").is_ok());
    assert!(validate_publish_branch("feature").is_ok());
    for bad in [
        "",
        "refs/heads/main",
        "-f",
        "a..b",
        "a b",
        "a@{b}",
        "a/.b",
        "a/",
        "/a",
        "a.lock",
        "a;rm",
    ] {
        assert!(
            validate_publish_branch(bad).is_err(),
            "应拒绝非法分支名：{bad}"
        );
    }
}

#[test]
fn credential_debug_is_redacted() {
    let cred = HostCredential::github("ghp_secret_value");
    let dbg = format!("{cred:?}");
    assert!(!dbg.contains("ghp_secret_value"));
    assert!(dbg.contains("<redacted>"));
    assert_eq!(cred.host(), "github.com");
}

#[tokio::test]
async fn publish_new_branch_succeeds_and_observed_head_matches() {
    let base = tmpdir("success");
    let (repo, remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "fix-auth");
    let head = commit_file(&wt, "fix.txt", "hello\n");

    let outcome = ava_worktree::publish(input(&repo, &wt, "worktree/fix-auth"))
        .await
        .unwrap();
    assert_eq!(
        outcome,
        PublishOutcome::Published {
            observed_head: head.clone()
        }
    );

    // 远端 tip 与本地 head 一致。
    let remote_head = git_ok(
        &remote,
        &["rev-parse", "refs/heads/worktree/fix-auth"],
    );
    assert_eq!(remote_head, head);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn expected_head_mismatch_is_rejected_and_remote_unchanged() {
    let base = tmpdir("lease");
    let (repo, remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "lease-check");
    // 先把 worktree 分支推到远端（建立远端 tip）。
    let first_head = commit_file(&wt, "a.txt", "a\n");
    let ok = ava_worktree::publish(input(&repo, &wt, "worktree/lease-check"))
        .await
        .unwrap();
    assert!(matches!(ok, PublishOutcome::Published { .. }));
    // 再产生一个本地新提交。
    let second_head = commit_file(&wt, "b.txt", "b\n");
    assert_ne!(first_head, second_head);

    // expected_head 写错（用 first_head 作为“观察到的远端 tip”，但远端已被别人更新）。
    // 直接构造：远端 tip = first_head，本地想强推 second_head，但 lease 期望写了一个
    // 不存在的 tip，必然 lease mismatch。
    let mut req = input(&repo, &wt, "worktree/lease-check");
    req.expected_head = Some("0".repeat(40));
    let outcome = ava_worktree::publish(req).await.unwrap();
    match outcome {
        PublishOutcome::Rejected { reason } => {
            assert_eq!(reason, RejectionReason::LeaseMismatch);
        }
        other => panic!("应 Rejected(LeaseMismatch)，实际：{other:?}"),
    }
    // 远端 tip 未变（仍为 first_head）。
    let remote_head = git_ok(
        &remote,
        &["rev-parse", "refs/heads/worktree/lease-check"],
    );
    assert_eq!(remote_head, first_head);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn rejection_text_redacts_credentials() {
    let base = tmpdir("redact");
    let (repo, remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "redact");
    commit_file(&wt, "a.txt", "a\n");
    // 先推送建立远端分支。
    let ok = ava_worktree::publish(input(&repo, &wt, "worktree/redact"))
        .await
        .unwrap();
    assert!(matches!(ok, PublishOutcome::Published { .. }));
    // 制造非快进：远端分支前进到另一个提交（通过临时 clone 推）。
    let other = base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    git_ok(&base, &["clone", "-q", remote.to_str().unwrap(), other.to_str().unwrap()]);
    git_ok(&other, &["config", "user.email", "o@example.com"]);
    git_ok(&other, &["config", "user.name", "Other"]);
    git_ok(&other, &["checkout", "-q", "worktree/redact"]);
    std::fs::write(other.join("other.txt"), "o\n").unwrap();
    git_ok(&other, &["add", "."]);
    git_ok(&other, &["commit", "-q", "-m", "other"]);
    git_ok(&other, &["push", "-q", "origin", "worktree/redact"]);

    // 本地 worktree 也新提交，形成分叉。
    commit_file(&wt, "b.txt", "b\n");
    let req = input(&repo, &wt, "worktree/redact");
    let token = "ghp_test_token_should_not_leak".to_string();
    let outcome = ava_worktree::publish(req).await.unwrap();
    let dbg = format!("{outcome:?}");
    assert!(!dbg.contains(&token), "结果文本不应含凭据：{dbg}");
    match outcome {
        PublishOutcome::Rejected { reason } => {
            let reason_text = format!("{reason:?}");
            assert!(!reason_text.contains(&token), "拒绝原因不应含凭据：{reason_text}");
        }
        // 传输层判定视远端配置而定，但绝不允许 Published。
        PublishOutcome::Unknown => {}
        other => panic!("分叉推送不应成功：{other:?}"),
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unreachable_remote_is_unknown() {
    let base = tmpdir("unknown");
    let (repo, _remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "unknown");
    commit_file(&wt, "a.txt", "a\n");
    // 把 origin 指向不可连通的本机端口（连接拒绝 → 传输层故障 → Unknown）。
    git_ok(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "http://127.0.0.1:1/never.git",
        ],
    );
    let mut req = input(&repo, &wt, "worktree/unknown");
    req.timeout_override_secs = Some(15);
    let outcome = ava_worktree::publish(req).await.unwrap();
    assert_eq!(outcome, PublishOutcome::Unknown);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn timeout_is_unknown() {
    let base = tmpdir("timeout");
    let (repo, _remote) = init_repo_with_remote(&base);
    let wt = add_worktree(&repo, "timeout");
    commit_file(&wt, "a.txt", "a\n");
    let mut req = input(&repo, &wt, "worktree/timeout");
    req.timeout_override_secs = Some(0);
    let outcome = ava_worktree::publish(req).await.unwrap();
    assert_eq!(outcome, PublishOutcome::Unknown);
    let _ = std::fs::remove_dir_all(&base);
}
