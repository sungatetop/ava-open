//! `store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use serial_test::serial;

fn summary(turn: &str) -> WorkspaceChangesSummary {
    WorkspaceChangesSummary {
        seq: 0,
        turn_uuid: turn.into(),
        files: vec![WorkspaceChangedFile {
            path: "a.txt".into(),
            display: "a.txt".into(),
            status: ChangeStatus::Modified,
            old_path: None,
            added: 1,
            deleted: 0,
            binary: false,
            oversized: false,
        }],
        total: 1,
        added: 1,
        deleted: 0,
    }
}

#[test]
#[serial]
fn record_assigns_sequential_seq_and_backfills_summary() {
    let store = ChangesStore::new();
    let first = summary("t1");
    let seq1 = store
        .record("s", first.clone(), vec![WorkspaceFileDiff::Binary])
        .seq;
    let seq2 = store.record("s", summary("t2"), vec![]).seq;
    assert_eq!((seq1, seq2), (1, 2));
    // seq 回填：存储侧 summary.seq 与 record 返回值一致。
    assert_eq!(
        store.summary("s", seq1).unwrap(),
        WorkspaceChangesSummary { seq: seq1, ..first }
    );
    // 不同会话独立计数。
    assert_eq!(store.record("other", summary("t3"), vec![]).seq, 1);
}

#[test]
#[serial]
fn capacity_eviction_drops_oldest() {
    let store = ChangesStore::new();
    let default_capacity = ChangesLimits::default().max_records_per_session;
    for i in 0..=default_capacity {
        let seq = store.record("s", summary(&format!("t{i}")), vec![]).seq;
        assert_eq!(seq, i as u64 + 1);
    }
    // 最旧（seq=1）被淘汰，最新保留。
    assert_eq!(store.summary("s", 1), None);
    assert!(store.summary("s", default_capacity as u64 + 1).is_some());
}

#[test]
#[serial]
fn set_limits_takes_effect_on_eviction() {
    let store = ChangesStore::new();
    store.set_limits(ChangesLimits {
        max_files: 1,
        max_records_per_session: 2,
    });
    assert_eq!(
        store.limits(),
        ChangesLimits {
            max_files: 1,
            max_records_per_session: 2
        }
    );
    store.record("s", summary("t1"), vec![]);
    store.record("s", summary("t2"), vec![]);
    store.record("s", summary("t3"), vec![]);
    // 自定义容量生效：seq=1 被淘汰。
    assert_eq!(store.summary("s", 1), None);
    assert!(store.summary("s", 3).is_some());
}

#[test]
#[serial]
fn changed_file_serializes_status_and_old_path() {
    // 非 renamed：status 序列化，old_path 缺省。
    let file = WorkspaceChangedFile {
        path: "new.txt".into(),
        display: "new.txt".into(),
        status: ChangeStatus::Added,
        old_path: None,
        added: 3,
        deleted: 0,
        binary: false,
        oversized: false,
    };
    let json = serde_json::to_value(&file).unwrap();
    assert_eq!(json["status"], "added");
    assert!(json.get("old_path").is_none());

    // renamed：status + old_path 同时序列化。
    let renamed = WorkspaceChangedFile {
        status: ChangeStatus::Renamed,
        old_path: Some("old.txt".into()),
        ..file
    };
    let json = serde_json::to_value(&renamed).unwrap();
    assert_eq!(json["status"], "renamed");
    assert_eq!(json["old_path"], "old.txt");
}

#[test]
#[serial]
fn file_diff_aligns_with_summary_index() {
    let store = ChangesStore::new();
    let seq = store
        .record("s", summary("t"), vec![WorkspaceFileDiff::Binary])
        .seq;
    assert_eq!(
        store.file_diff("s", seq, 0),
        Some(WorkspaceFileDiff::Binary)
    );
    assert_eq!(store.file_diff("s", seq, 1), None);
    assert_eq!(store.file_diff("s", seq + 1, 0), None);
    assert_eq!(store.file_diff("missing", seq, 0), None);
}

#[test]
#[serial]
fn clear_session_removes_records_and_counter() {
    let store = ChangesStore::new();
    let seq = store.record("s", summary("t"), vec![]).seq;
    store.clear_session("s");
    assert_eq!(store.summary("s", seq), None);
    // seq 计数器一并重置。
    assert_eq!(store.record("s", summary("t2"), vec![]).seq, 1);
}

/// 构造 sidecar 单行 JSON（测试辅助）。
fn sidecar_line(seq: u64, turn: &str) -> String {
    let mut s = summary(turn);
    s.seq = seq;
    serde_json::to_string(&ChangeRecord {
        seq,
        summary: s,
        diffs: vec![],
    })
    .unwrap()
}

#[test]
#[serial]
fn ensure_loaded_hydrates_history_and_continues_seq() {
    let dir = std::env::temp_dir().join(format!("ava_changes_store_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sidecar = dir.join("s.jsonl");
    // 两条历史 + 同 turn 覆盖（t-old2 写两次，文件序取最新）。
    std::fs::write(
        &sidecar,
        format!(
            "{}\n{}\n{}\n",
            sidecar_line(1, "t-old"),
            sidecar_line(2, "t-old2"),
            sidecar_line(3, "t-old2")
        ),
    )
    .unwrap();
    let store = ChangesStore::new();
    store.ensure_loaded("s", Some(&sidecar));
    // 回灌可读；同 turn 旧行（seq=2）被覆盖丢弃。
    assert_eq!(store.summary("s", 1).unwrap().turn_uuid, "t-old");
    assert_eq!(store.summary("s", 3).unwrap().turn_uuid, "t-old2");
    assert_eq!(store.summary("s", 2), None);
    // 新记录从 max+1 续（不与 sidecar 既有 seq 撞号）。
    assert_eq!(store.record("s", summary("t-new"), vec![]).seq, 4);
    // 重复回灌幂等（loaded 登记，不重复合并）。
    store.ensure_loaded("s", Some(&sidecar));
    assert_eq!(
        store.summary("s", 1).map(|s| s.turn_uuid),
        Some("t-old".into())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn ensure_loaded_without_sidecar_marks_loaded_memory_only() {
    let store = ChangesStore::new();
    store.ensure_loaded("s", None);
    // 空回灌后可正常记录、读取（回灌路径缺省不阻塞主流程）。
    let seq = store.record("s", summary("t"), vec![]).seq;
    assert_eq!(seq, 1);
    assert!(store.summary("s", seq).is_some());
}

#[test]
#[serial]
fn summaries_returns_all_in_order_and_empty_for_unknown() {
    let store = ChangesStore::new();
    store.record("s", summary("t1"), vec![]);
    store.record("s", summary("t2"), vec![]);
    // 队首最旧：列表按记录序返回全部轮次（回灌端点契约）。
    let summaries = store.summaries("s");
    let turns: Vec<&str> = summaries.iter().map(|s| s.turn_uuid.as_str()).collect();
    assert_eq!(turns, vec!["t1", "t2"]);
    // 未知会话返回空列表（HTTP 200 + []，前端静默降级）。
    assert!(store.summaries("missing").is_empty());
}
