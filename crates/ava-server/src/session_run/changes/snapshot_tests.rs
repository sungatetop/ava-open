//! `snapshot` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

/// 同步跑 git（测试辅助；快照实现走异步包装）。
fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new(if cfg!(windows) { "git.exe" } else { "git" })
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// 临时 git 仓库（用完清理）。
fn temp_repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_changes_snap_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    dir
}

#[tokio::test]
#[serial]
async fn snapshot_diff_lists_tracked_and_untracked_changes() {
    let dir = temp_repo("diff");
    let scratch = dir.join(".scratch");

    // 基线：一个已跟踪文件 + 一个未跟踪文件。
    std::fs::write(dir.join("tracked.txt"), "a\n").unwrap();
    std::fs::write(dir.join("untracked.txt"), "u\n").unwrap();
    let before = snapshot_tree(&dir, &scratch).await.unwrap();

    // 修改已跟踪、新建另一个未跟踪文件。
    std::fs::write(dir.join("tracked.txt"), "a\nb\n").unwrap();
    std::fs::write(dir.join("new.txt"), "n1\nn2\n").unwrap();
    let after = snapshot_tree(&dir, &scratch).await.unwrap();

    let mut changes = diff_trees(&dir, &before, &after).await;
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        changes,
        vec![
            TreeChange { path: "new.txt".into(), added: 2, deleted: 0, binary: false },
            TreeChange { path: "tracked.txt".into(), added: 1, deleted: 0, binary: false },
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn snapshot_diff_reports_binary_via_numstat_dash() {
    let dir = temp_repo("bin");
    let scratch = dir.join(".scratch");

    let before = snapshot_tree(&dir, &scratch).await.unwrap();
    std::fs::write(dir.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    let after = snapshot_tree(&dir, &scratch).await.unwrap();

    let changes = diff_trees(&dir, &before, &after).await;
    assert_eq!(
        changes,
        vec![TreeChange { path: "blob.bin".into(), added: 0, deleted: 0, binary: true }]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn snapshot_tree_returns_none_outside_repo() {
    let dir = std::env::temp_dir().join(format!("ava_changes_snap_norepo_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let scratch = dir.join(".scratch");
    assert_eq!(snapshot_tree(&dir, &scratch).await, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn blob_text_reads_snapshot_side_and_reports_absent() {
    let dir = temp_repo("blob");
    let scratch = dir.join(".scratch");

    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
    let tree = snapshot_tree(&dir, &scratch).await.unwrap();
    assert_eq!(blob_text(&dir, &tree, "a.txt").await.unwrap(), Some("hello\n".into()));
    assert_eq!(blob_text(&dir, &tree, "missing.txt").await.unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn side_text_read_maps_error_to_oversized() {
    // cat-file 对目录形态 blob 会失败 → Oversized（错误统一映射）。
    let dir = temp_repo("side");
    let scratch = dir.join(".scratch");
    std::fs::create_dir(dir.join("sub")).unwrap();
    let tree = snapshot_tree(&dir, &scratch).await.unwrap();
    assert!(matches!(
        SideText::read(&dir, &tree, "sub").await,
        SideText::Oversized
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn text_hunks_marks_added_and_removed_lines() {
    let hunks = text_hunks("a\nb\nc\n", "a\nB\nc\nd\n");
    assert_eq!(hunks.len(), 1);
    let hunk = &hunks[0];
    assert_eq!(hunk.old_start, 1);
    assert_eq!(hunk.new_start, 1);
    assert_eq!(
        hunk.lines,
        vec![" a\n".to_string(), "-b\n".to_string(), "+B\n".to_string(), "+d\n".to_string(), " c\n".to_string()]
    );
    // 全等无分段。
    assert!(text_hunks("same\n", "same\n").is_empty());
}

#[test]
#[serial]
fn count_changes_matches_numstat_semantics() {
    assert_eq!(count_changes(Some("a\nb\n"), Some("a\nc\n")), (1, 1));
    assert_eq!(count_changes(None, Some("x\ny\n")), (2, 0));
    assert_eq!(count_changes(Some("x\n"), None), (0, 1));
    assert_eq!(count_changes(Some("same\n"), Some("same\n")), (0, 0));
}

#[test]
#[serial]
fn looks_binary_detects_nul_byte() {
    assert!(looks_binary(&[0x00, 0x01]));
    assert!(!looks_binary(b"plain text"));
}
