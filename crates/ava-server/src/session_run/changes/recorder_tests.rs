//! `recorder` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::session_run::changes::persist;

/// 同步跑 git（测试辅助）。
fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new(if cfg!(windows) { "git.exe" } else { "git" })
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 临时 git 仓库（用完清理）。
fn temp_repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_changes_rec_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    dir
}

/// 临时普通目录（非 git；用完清理）。
fn temp_plain_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_changes_rec_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn recorder(store: &Arc<ChangesStore>, cwd: &Path) -> Arc<TurnChangesRecorder> {
    TurnChangesRecorder::new(
        Arc::clone(store),
        "s1".into(),
        "turn-1".into(),
        cwd.to_path_buf(),
        /*sidecar_path*/ None,
    )
}

/// 等待基线快照完成并回填为已完成的句柄（消除基线与后续写文件的竞态，
/// 使 git 对比断言确定性；仅测试用）。
async fn settle_baseline(rec: &Arc<TurnChangesRecorder>) {
    let handle = rec
        .baseline_task
        .lock()
        .await
        .take()
        .expect("baseline spawned by start()");
    let tree = handle.await.unwrap();
    rec.baseline_task
        .lock()
        .await
        .replace(tokio::spawn(async move { tree }));
}

#[test]
#[serial]
fn mutation_path_only_matches_file_tools_with_path() {
    assert_eq!(
        mutation_path("WriteFile", &json!({"path": "a.txt"})),
        Some(PathBuf::from("a.txt"))
    );
    assert_eq!(
        mutation_path("EditFile", &json!({"path": " b.txt "})),
        Some(PathBuf::from("b.txt"))
    );
    // 其他工具 / 缺参数 / 空路径均不捕获。
    assert_eq!(mutation_path("ReadFile", &json!({"path": "a.txt"})), None);
    assert_eq!(mutation_path("WriteFile", &json!({})), None);
    assert_eq!(mutation_path("WriteFile", &json!({"path": "  "})), None);
    assert_eq!(mutation_path("WriteFile", &json!({"path": 3})), None);
}

#[tokio::test]
#[serial]
async fn git_repo_flow_records_summary_and_diff() {
    let dir = temp_repo("flow");
    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);

    rec.start().await;
    settle_baseline(&rec).await;
    // 新建文件（工具捕获：执行前不存在）。
    rec.capture("WriteFile", &json!({"path": "a.txt"}));
    std::fs::write(dir.join("a.txt"), "line1\nline2\n").unwrap();

    let seq = rec.finish().await.unwrap();
    let summary = store.summary("s1", seq).unwrap();
    assert_eq!(summary.turn_uuid, "turn-1");
    assert_eq!(summary.seq, seq);
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].path, "a.txt");
    assert_eq!(summary.files[0].status, ChangeStatus::Added);
    assert_eq!(summary.files[0].old_path, None);
    assert_eq!(summary.files[0].added, 2);
    assert_eq!(summary.added, 2);
    assert_eq!(summary.deleted, 0);

    let diff = store.file_diff("s1", seq, 0).unwrap();
    match diff {
        WorkspaceFileDiff::Text {
            before,
            after,
            hunks,
        } => {
            assert!(!before);
            assert!(after);
            assert!(hunks
                .iter()
                .any(|h| h.lines.iter().any(|l| l == "+line1\n")));
        }
        other => panic!("expected text diff, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn git_repo_edit_produces_before_and_after_hunks() {
    let dir = temp_repo("edit");
    std::fs::write(dir.join("b.txt"), "old\n").unwrap();
    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);

    rec.start().await;
    settle_baseline(&rec).await;
    // 直接改已跟踪文件（不经工具捕获，走 git 快照对比）。
    std::fs::write(dir.join("b.txt"), "new\n").unwrap();
    let seq = rec.finish().await.unwrap();
    let summary = store.summary("s1", seq).unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].status, ChangeStatus::Modified);
    assert_eq!((summary.files[0].added, summary.files[0].deleted), (1, 1));

    match store.file_diff("s1", seq, 0).unwrap() {
        WorkspaceFileDiff::Text {
            before,
            after,
            hunks,
        } => {
            assert!(before && after);
            assert_eq!(
                hunks[0].lines,
                vec!["-old\n".to_string(), "+new\n".to_string()]
            );
        }
        other => panic!("expected text diff, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn non_git_dir_falls_back_to_captured_files() {
    let dir = temp_plain_dir("nogit");
    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);

    rec.start().await;
    rec.capture("WriteFile", &json!({"path": "note.md"}));
    std::fs::write(dir.join("note.md"), "hello\n").unwrap();
    // 未捕获路径的改动（非 git 目录下无从感知）不出现。
    std::fs::write(dir.join("uncaptured.txt"), "x\n").unwrap();

    let seq = rec.finish().await.unwrap();
    let summary = store.summary("s1", seq).unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].path, "note.md");
    assert_eq!(summary.files[0].status, ChangeStatus::Added);
    match store.file_diff("s1", seq, 0).unwrap() {
        WorkspaceFileDiff::Text { before, after, .. } => {
            assert!(!before && after);
        }
        other => panic!("expected text diff, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn finish_without_changes_returns_none() {
    let dir = temp_repo("none");
    std::fs::write(dir.join("keep.txt"), "k\n").unwrap();
    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);

    rec.start().await;
    // 未捕获工具、工作树无变化。
    assert_eq!(rec.finish().await, None);
    assert!(store.summary("s1", 1).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn unchanged_captured_file_is_skipped() {
    let dir = temp_plain_dir("same");
    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);

    rec.start().await;
    // 捕获后内容未变（工具实际未落盘改动）不列项。
    std::fs::write(dir.join("same.txt"), "v1\n").unwrap();
    rec.capture("WriteFile", &json!({"path": "same.txt"}));
    assert_eq!(rec.finish().await, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn git_rename_lists_renamed_status_with_old_path() {
    let dir = temp_repo("rename");
    // 预置已跟踪文件（根目录 + 子目录各一，后者验证 numstat 折叠形式解析）。
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("old.txt"), "alpha\nbeta\n").unwrap();
    std::fs::write(dir.join("sub").join("inner.txt"), "one\ntwo\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-m", "init"]);

    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);
    rec.start().await;
    settle_baseline(&rec).await;
    // 纯改名（内容不变，相似度 100%）。
    git(&dir, &["mv", "old.txt", "new.txt"]);
    git(&dir, &["mv", "sub/inner.txt", "sub/renamed.txt"]);

    let seq = rec.finish().await.unwrap();
    let summary = store.summary("s1", seq).unwrap();
    assert_eq!(summary.total, 2);
    // 根目录改名（display 序：new.txt 在前）。
    let root = &summary.files[0];
    assert_eq!(root.path, "new.txt");
    assert_eq!(root.status, ChangeStatus::Renamed);
    assert_eq!(root.old_path.as_deref(), Some("old.txt"));
    assert_eq!((root.added, root.deleted), (0, 0));
    // 子目录改名（numstat 折叠为 `sub/{inner.txt => renamed.txt}`）。
    let nested = &summary.files[1];
    assert_eq!(nested.path, "sub/renamed.txt");
    assert_eq!(nested.status, ChangeStatus::Renamed);
    assert_eq!(nested.old_path.as_deref(), Some("sub/inner.txt"));
    // rename 的 diff：两侧均存在、无内容变化。
    match store.file_diff("s1", seq, 0).unwrap() {
        WorkspaceFileDiff::Text {
            before,
            after,
            hunks,
        } => {
            assert!(before && after);
            assert!(hunks.is_empty());
        }
        other => panic!("expected text diff, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn captured_deleted_file_reports_deleted_status() {
    let dir = temp_plain_dir("del");
    std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
    let store = Arc::new(ChangesStore::new());
    let rec = recorder(&store, &dir);

    rec.start().await;
    // 捕获已存在文件后删除（非 git 目录，走捕获补漏路径）。
    rec.capture("EditFile", &json!({"path": "gone.txt"}));
    std::fs::remove_file(dir.join("gone.txt")).unwrap();

    let seq = rec.finish().await.unwrap();
    let summary = store.summary("s1", seq).unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].path, "gone.txt");
    assert_eq!(summary.files[0].status, ChangeStatus::Deleted);
    assert_eq!((summary.files[0].added, summary.files[0].deleted), (0, 1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn finish_appends_sidecar_record_when_configured() {
    let dir = temp_plain_dir("sidecar");
    let sidecar = dir.join("changes").join("s1.jsonl");
    let store = Arc::new(ChangesStore::new());
    let rec = TurnChangesRecorder::new(
        Arc::clone(&store),
        "s1".into(),
        "turn-1".into(),
        dir.clone(),
        Some(sidecar.clone()),
    );
    rec.capture("WriteFile", &json!({"path": "note.md"}));
    std::fs::write(dir.join("note.md"), "hello\n").unwrap();

    let seq = rec.finish().await.unwrap();
    // sidecar 一行 JSONL：seq 与内存一致、摘要/diff 完整可反序列化。
    let records = persist::load_records(&sidecar);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].seq, seq);
    assert_eq!(records[0].summary.turn_uuid, "turn-1");
    assert_eq!(records[0].summary.files[0].path, "note.md");
    assert_eq!(records[0].diffs.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
