#![allow(deprecated)]
//! `search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::transcript::Session;

/// 建独立临时 store（测试间互不干扰），返回 `(data_dir, store)`。
fn temp_store(tag: &str) -> (PathBuf, SessionStore) {
    let data_dir = std::env::temp_dir()
        .join(format!("ava_transcript_search_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&data_dir);
    let ws = data_dir.join("ws");
    let store = SessionStore::new(&data_dir, &ws).unwrap();
    (data_dir, store)
}

fn cleanup(data_dir: &Path) {
    let _ = std::fs::remove_dir_all(data_dir);
}

fn deadline_ahead() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

/// 在指定 store 下打开（或新建）固定 id 的会话并追加一条用户消息。
fn write_user_message(store: &SessionStore, session_id: &str, text: &str) {
    let mut session = Session::open_or_start(&store.store_dir, &store.workspace_root, session_id)
        .unwrap();
    session.append_user("u1", text).unwrap();
}

#[test]
fn search_finds_hits_across_sessions_with_snippet() {
    let (dir, store) = temp_store("cross");
    write_user_message(&store, "0x1-1", "The deploy pipeline failed because SECRET_TOKEN was missing");
    write_user_message(&store, "0x2-2", "Unrelated chat about recipes");
    let mut s2 = Session::open_or_start(&store.store_dir, &store.workspace_root, "0x2-2").unwrap();
    s2.append_user("u2", "Please rotate SECRET_TOKEN in the vault").unwrap();

    let results = store
        .search_sessions("SECRET_TOKEN", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
        .unwrap();
    assert!(!results.truncated);
    assert_eq!(results.hits.len(), 2);
    // 最新会话在前（list_ids 排序口径）。
    assert_eq!(results.hits[0].session_id, "0x2-2");
    assert_eq!(results.hits[0].seq, 1);
    assert!(results.hits[0].snippet.contains("SECRET_TOKEN"));
    assert_eq!(results.hits[1].session_id, "0x1-1");
    assert_eq!(results.hits[1].seq, 0);
    assert!(results.hits[1].snippet.contains("SECRET_TOKEN"));
    cleanup(&dir);
}

#[test]
fn search_is_case_insensitive_and_collapses_whitespace() {
    let (dir, store) = temp_store("casefold");
    write_user_message(&store, "0x3-1", "We fixed the Race Condition in the scheduler");
    let results = store
        .search_sessions("  race   condition ", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
        .unwrap();
    assert_eq!(results.hits.len(), 1);
    assert!(results.hits[0].snippet.contains("Race Condition"));
    cleanup(&dir);
}

#[test]
fn search_skips_meta_tool_and_thinking_text() {
    let (dir, store) = temp_store("skipkinds");
    let mut session =
        Session::open_or_start(&store.store_dir, &store.workspace_root, "0x4-1").unwrap();
    session.append_user_meta("m1", "METAONLY_MARKER routing rule").unwrap();
    session
        .append_assistant("a1", "", "thinking contains THINKONLY_MARKER", &[])
        .unwrap();
    session
        .append_tool_result("t1", "call-1", "Bash", "TOOLONLY_MARKER output".into(), false, None)
        .unwrap();
    session.append_user("u1", "VISIBLE_MARKER in plain user text").unwrap();

    for marker in ["METAONLY_MARKER", "THINKONLY_MARKER", "TOOLONLY_MARKER"] {
        let results = store
            .search_sessions(marker, DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
            .unwrap();
        assert!(results.hits.is_empty(), "{marker} should not be searchable");
    }
    let results = store
        .search_sessions("VISIBLE_MARKER", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
        .unwrap();
    assert_eq!(results.hits.len(), 1);
    cleanup(&dir);
}

#[test]
fn search_excludes_caller_session() {
    let (dir, store) = temp_store("exclude");
    write_user_message(&store, "0x5-1", "EXCLUSIVE_MARKER here");
    write_user_message(&store, "0x5-2", "EXCLUSIVE_MARKER in prior session");
    let results = store
        .search_sessions("EXCLUSIVE_MARKER", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), Some("0x5-1"))
        .unwrap();
    assert_eq!(results.hits.len(), 1);
    assert_eq!(results.hits[0].session_id, "0x5-2");
    cleanup(&dir);
}

#[test]
fn search_respects_max_results_and_reports_truncation() {
    let (dir, store) = temp_store("cap");
    for id in ["0x6-1", "0x6-2", "0x6-3"] {
        write_user_message(&store, id, "CAPPED_MARKER everywhere");
    }
    let results = store
        .search_sessions("CAPPED_MARKER", 2, deadline_ahead(), None)
        .unwrap();
    assert_eq!(results.hits.len(), 2);
    assert!(results.truncated);
    cleanup(&dir);
}

#[test]
fn search_reports_truncation_when_deadline_passes() {
    let (dir, store) = temp_store("deadline");
    write_user_message(&store, "0x7-1", "LATE_MARKER");
    // 已到期的 deadline：立即中断，返回空集 + truncated。
    let results = store
        .search_sessions("LATE_MARKER", DEFAULT_MAX_SEARCH_RESULTS, Instant::now(), None)
        .unwrap();
    assert!(results.hits.is_empty());
    assert!(results.truncated);
    cleanup(&dir);
}

#[test]
fn search_rejects_blank_and_nul_queries() {
    let (dir, store) = temp_store("badquery");
    for bad in ["", "   ", "bad\0query"] {
        let err = store
            .search_sessions(bad, DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
            .unwrap_err();
        assert!(err.to_string().contains("io:"), "query {bad:?} should be rejected");
    }
    cleanup(&dir);
}

#[test]
fn search_is_scoped_to_store_workspace() {
    // 同一 data_dir、两个不同 workspace：project 指纹隔离保证互不可见。
    let data_dir = std::env::temp_dir()
        .join(format!("ava_transcript_search_{}_scoped", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    let store_a = SessionStore::new(&data_dir, data_dir.join("ws-a")).unwrap();
    let store_b = SessionStore::new(&data_dir, data_dir.join("ws-b")).unwrap();
    assert_ne!(store_a.store_dir, store_b.store_dir);
    write_user_message(&store_b, "0x8-1", "ISOLATED_MARKER only in workspace B");
    let results_a = store_a
        .search_sessions("ISOLATED_MARKER", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
        .unwrap();
    assert!(results_a.hits.is_empty(), "workspace A must not see workspace B sessions");
    let results_b = store_b
        .search_sessions("ISOLATED_MARKER", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
        .unwrap();
    assert_eq!(results_b.hits.len(), 1);
    cleanup(&data_dir);
}

#[test]
fn snippet_marks_truncation_with_ellipsis() {
    let long = format!("{}{}{}", "x".repeat(200), "NEEDLE", "y".repeat(200));
    let (dir, store) = temp_store("snippet");
    write_user_message(&store, "0x9-1", &long);
    let results = store
        .search_sessions("NEEDLE", DEFAULT_MAX_SEARCH_RESULTS, deadline_ahead(), None)
        .unwrap();
    let snippet = &results.hits[0].snippet;
    assert!(snippet.starts_with('…'));
    assert!(snippet.ends_with('…'));
    assert!(snippet.contains("NEEDLE"));
    assert!(snippet.chars().count() < long.chars().count());
    cleanup(&dir);
}

#[test]
fn read_window_returns_context_around_seq() {
    let (dir, store) = temp_store("window");
    let mut session =
        Session::open_or_start(&store.store_dir, &store.workspace_root, "0x10-1").unwrap();
    session.append_user("u1", "first question").unwrap();
    session.append_assistant("a1", "answer one", "", &[]).unwrap();
    session.append_user("u2", "second question").unwrap();
    session.append_assistant("a2", "answer two", "", &[]).unwrap();

    let window = store.read_window("0x10-1", 2, 1, 1).unwrap();
    let seqs: Vec<usize> = window.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
    let texts: Vec<&str> = window
        .iter()
        .map(|(_, item)| match &item.message.as_ref().unwrap().content[0] {
            TranscriptBlock::Text { text } => text.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(texts, vec!["answer one", "second question", "answer two"]);
    cleanup(&dir);
}

#[test]
fn read_window_clamps_at_file_boundaries() {
    let (dir, store) = temp_store("edge");
    let mut session =
        Session::open_or_start(&store.store_dir, &store.workspace_root, "0x11-1").unwrap();
    session.append_user("u1", "only message").unwrap();
    let window = store.read_window("0x11-1", 0, 5, 5).unwrap();
    assert_eq!(window.len(), 1);
    assert_eq!(window[0].0, 0);
    cleanup(&dir);
}

#[test]
fn read_window_rejects_out_of_range_seq() {
    let (dir, store) = temp_store("badseq");
    write_user_message(&store, "0x12-1", "single message");
    let err = store.read_window("0x12-1", 42, 1, 1).unwrap_err();
    assert!(err.to_string().contains("no item at seq 42"));
    cleanup(&dir);
}

#[test]
fn read_window_rejects_path_traversal() {
    let (dir, store) = temp_store("traversal");
    for bad in ["../0x13-1", "a/b", "a\\b", "a:b", "..", ""] {
        let err = store.read_window(bad, 0, 0, 0).unwrap_err();
        assert!(
            err.to_string().contains("非法会话 id"),
            "session id {bad:?} should be rejected"
        );
    }
    cleanup(&dir);
}
