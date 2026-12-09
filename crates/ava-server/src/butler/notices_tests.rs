//! `notices` 模块单元测试（append/load_window 落盘与分页）。

use super::{append_in, load_window_in, NOTICES_FILE};
use crate::butler::BUTLER_DIR;
use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::fs;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_notices_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
#[serial]
fn append_creates_file_and_load_window_reads_back() {
    let dir = temp_dir("roundtrip");
    append_in(
        &UserPartition::public(&dir),
        "L2",
        "巡检完成",
        "共 3 条更新",
        None,
    );
    append_in(
        &UserPartition::public(&dir),
        "L4",
        "需要你处理",
        "worker 未决升级",
        Some("ws-1"),
    );
    let file = dir.join(BUTLER_DIR).join(NOTICES_FILE);
    assert!(file.exists());
    // 时间正序回读全部 2 条，无更早。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 0, 10);
    assert_eq!(entries.len(), 2);
    assert!(!has_more);
    assert_eq!(entries[0].title, "巡检完成");
    assert_eq!(entries[0].level, "L2");
    assert_eq!(entries[0].session_id, None);
    assert_eq!(entries[1].session_id.as_deref(), Some("ws-1"));
    // id 稳定且不重复（前端去重键）。
    assert_ne!(entries[0].id, entries[1].id);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_window_paginates_from_tail() {
    let dir = temp_dir("page");
    for i in 0..5 {
        append_in(
            &UserPartition::public(&dir),
            "L2",
            &format!("n{i}"),
            "body",
            None,
        );
    }
    // 最近 2 条（n3、n4），仍有更早。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 0, 2);
    assert_eq!(
        entries.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(),
        vec!["n3", "n4"]
    );
    assert!(has_more);
    // 越过头部：窗口收紧且 has_more=false。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 4, 10);
    assert_eq!(entries[0].title, "n0");
    assert!(!has_more);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_window_on_missing_dir_is_empty_without_more() {
    let dir = std::path::Path::new("Z:\\ava_definitely_missing_notices_dir");
    let (entries, has_more) = load_window_in(&UserPartition::public(dir), 0, 10);
    assert!(entries.is_empty());
    assert!(!has_more);
}

// ── 用户分区与旧文件搬迁（UX 报告 10.5） ─────────────────────────

#[test]
#[serial]
fn legacy_machine_log_migrates_into_user_partition() {
    let dir = temp_dir("migrate");
    let user = UserPartition::for_user(&dir, "uid-notices-migrate").unwrap();
    // 未登录态先落一条旧机器级历史。
    append_in(&UserPartition::public(&dir), "L2", "旧通知", "body", None);
    let legacy = dir.join(BUTLER_DIR).join(NOTICES_FILE);
    let partition_file = dir
        .join("users")
        .join("uid-notices-migrate")
        .join(BUTLER_DIR)
        .join(NOTICES_FILE);

    // 登录态首次读取触发搬迁：旧历史在分区读取路径下可见。
    let (entries, _) = load_window_in(&user, 0, 10);
    assert_eq!(
        entries.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(),
        vec!["旧通知"]
    );
    assert!(partition_file.exists(), "分区文件应已落盘");
    assert!(
        legacy.exists(),
        "复制式搬迁保留旧文件（不与运行中写句柄竞争）"
    );
    // 幂等：删除旧文件后新通报追加进分区（不再回落机器级）。
    fs::remove_file(&legacy).unwrap();
    append_in(&user, "L3", "新通知", "body", None);
    let (entries, _) = load_window_in(&user, 0, 10);
    assert_eq!(entries.last().unwrap().title, "新通知");
    assert!(!legacy.exists(), "删除旧文件后不再回落机器级");
    let _ = fs::remove_dir_all(&dir);
}
