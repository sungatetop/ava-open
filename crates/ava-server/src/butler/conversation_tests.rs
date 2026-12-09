//! `conversation` 模块单元测试（append/load 尾部窗口分页与关键词检索）。

use super::{
    append_in, load_since_in, load_window_in, search_in, ConversationEntry, CONVERSATION_FILE,
};
use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::fs;
use std::path::Path;

use super::BUTLER_DIR;

/// 构造条目（content 为唯一区分位；role 交替）。
fn entry(content: &str) -> ConversationEntry {
    ConversationEntry {
        id: format!("id-{content}"),
        role: "user".to_string(),
        kind: "text".to_string(),
        content: content.to_string(),
        level: None,
        session_id: None,
        proposal: None,
        ts: "1794021224229".to_string(),
    }
}

/// 建临时数据目录并写入 n 条消息（内容 m0..m{n-1}）。
fn seeded_dir(tag: &str, n: usize) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_conv_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for i in 0..n {
        append_in(&UserPartition::public(&dir), &entry(&format!("m{i}"))).unwrap();
    }
    assert!(dir.join(BUTLER_DIR).join(CONVERSATION_FILE).exists());
    dir
}

#[test]
#[serial]
fn load_window_returns_tail_in_order_and_reports_more() {
    let dir = seeded_dir("window", 5);
    // 最近 2 条（m3、m4），仍有更早条目。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 0, 2);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].content, "m3");
    assert_eq!(entries[1].content, "m4");
    assert!(has_more);
    // offset=2 再取 2 条（m1、m2），仍有更早。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 2, 2);
    assert_eq!(
        entries
            .iter()
            .map(|e| e.content.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );
    assert!(has_more);
    // offset 越过头部：窗口收紧且 has_more=false。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 4, 10);
    assert_eq!(entries[0].content, "m0");
    assert!(!has_more);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_window_on_missing_dir_is_empty_without_more() {
    let dir = Path::new("Z:\\ava_definitely_missing_conv_dir");
    let (entries, has_more) = load_window_in(&UserPartition::public(dir), 0, 10);
    assert!(entries.is_empty());
    assert!(!has_more);
}

#[test]
#[serial]
fn load_since_returns_entries_after_cursor_and_caps_limit() {
    let dir = std::env::temp_dir().join(format!("ava_conv_since_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (i, ts) in ["1000", "2000", "3000", "4000"].iter().enumerate() {
        let mut e = entry(&format!("n{i}"));
        e.ts = (*ts).to_string();
        append_in(&UserPartition::public(&dir), &e).unwrap();
    }
    // 游标 2000：只回 3000 / 4000 两条。
    let hits = load_since_in(&UserPartition::public(&dir), 2000, 500);
    assert_eq!(
        hits.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
        vec!["n2", "n3"]
    );
    // limit 生效时保留最近 N 条。
    let hits = load_since_in(&UserPartition::public(&dir), 0, 2);
    assert_eq!(
        hits.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
        vec!["n2", "n3"]
    );
    // 游标在尾部：无新增。
    assert!(load_since_in(&UserPartition::public(&dir), 4000, 500).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn search_matches_case_insensitive_and_returns_total() {
    let dir = std::env::temp_dir().join(format!("ava_conv_search_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    append_in(&UserPartition::public(&dir), &entry("Deploy Report")).unwrap();
    append_in(&UserPartition::public(&dir), &entry("deploy 计划")).unwrap();
    append_in(&UserPartition::public(&dir), &entry("无关内容")).unwrap();
    // 大小写不敏感子串命中 2 条，时间正序。
    let (hits, total) = search_in(&UserPartition::public(&dir), "DEPLOY", 10);
    assert_eq!(total, 2);
    assert_eq!(hits[0].content, "Deploy Report");
    assert_eq!(hits[1].content, "deploy 计划");
    // limit=1 只回最近 1 条，total 仍为全量命中数。
    let (hits, total) = search_in(&UserPartition::public(&dir), "deploy", 1);
    assert_eq!(total, 2);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].content, "deploy 计划");
    // 无命中。
    let (hits, total) = search_in(&UserPartition::public(&dir), "不存在", 10);
    assert_eq!((hits.len(), total), (0, 0));
    let _ = fs::remove_dir_all(&dir);
}

// ── 用户分区与旧文件搬迁（UX 报告 10.5） ─────────────────────────

#[test]
#[serial]
fn missing_legacy_machine_log_is_noop() {
    let dir = std::env::temp_dir().join(format!("ava_conv_missing_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let user = UserPartition::for_user(&dir, "uid-conv-missing").unwrap();

    // 新用户没有旧机器级日志：读取返回空态，且不创建分区对话目录或触发迁移读取。
    let (entries, has_more) = load_window_in(&user, 0, 10);
    assert!(entries.is_empty());
    assert!(!has_more);
    assert!(!dir
        .join("users")
        .join("uid-conv-missing")
        .join(BUTLER_DIR)
        .exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn legacy_machine_log_migrates_into_user_partition() {
    let dir = std::env::temp_dir().join(format!("ava_conv_migrate_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // 未登录态先落两条旧机器级历史。
    append_in(&UserPartition::public(&dir), &entry("old-1")).unwrap();
    append_in(&UserPartition::public(&dir), &entry("old-2")).unwrap();
    let legacy = dir.join(BUTLER_DIR).join(CONVERSATION_FILE);
    let partition_file = dir
        .join("users")
        .join("uid-conv-migrate")
        .join(BUTLER_DIR)
        .join(CONVERSATION_FILE);

    let user = UserPartition::for_user(&dir, "uid-conv-migrate").unwrap();
    // 登录态首次读取触发搬迁：旧历史在分区读取路径下可见。
    let (entries, _) = load_window_in(&user, 0, 10);
    assert_eq!(
        entries
            .iter()
            .map(|e| e.content.as_str())
            .collect::<Vec<_>>(),
        vec!["old-1", "old-2"]
    );
    assert!(partition_file.exists(), "分区文件应已落盘");
    assert!(
        legacy.exists(),
        "复制式搬迁保留旧文件（不与运行中写句柄竞争）"
    );
    // 幂等：删除旧文件后新发言追加进分区（不再回落机器级）。
    fs::remove_file(&legacy).unwrap();
    append_in(&user, &entry("new-1")).unwrap();
    let (entries, _) = load_window_in(&user, 0, 10);
    assert_eq!(entries.last().unwrap().content, "new-1");
    assert!(!legacy.exists(), "删除旧文件后不再回落机器级");
    let _ = fs::remove_dir_all(&dir);
}
