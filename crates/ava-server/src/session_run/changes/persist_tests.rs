//! `persist` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::super::store::{ChangeStatus, WorkspaceChangedFile, WorkspaceChangesSummary};
use super::*;
use serial_test::serial;

/// 测试用临时目录（按 tag 隔离，避免同进程并行测试互踩）。
fn temp_dir(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_changes_persist_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn record(seq: u64, turn: &str) -> ChangeRecord {
    ChangeRecord {
        seq,
        summary: WorkspaceChangesSummary {
            seq,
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
        },
        diffs: vec![],
    }
}

#[test]
#[serial]
fn append_below_threshold_accumulates_history() {
    let dir = temp_dir("accum");
    std::fs::create_dir_all(&dir).unwrap();
    // 父目录不存在，append 应自建。
    let sidecar = dir.join("nested").join("s.jsonl");
    append_record(&sidecar, &record(1, "t1"), 20);
    append_record(&sidecar, &record(2, "t2"), 20);
    let records = load_records(&sidecar);
    assert_eq!(
        records
            .iter()
            .map(|r| (r.seq, r.summary.turn_uuid.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "t1"), (2, "t2")]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn append_same_turn_keeps_both_lines_and_compact_keeps_latest() {
    let dir = temp_dir("same_turn");
    std::fs::create_dir_all(&dir).unwrap();
    let sidecar = dir.join("s.jsonl");
    append_record(&sidecar, &record(1, "t1"), 20);
    append_record(&sidecar, &record(2, "t1"), 20);
    // 同 turn 两行都落盘（文件序后写覆盖先写由读端 ensure_loaded 决定）。
    let records = load_records(&sidecar);
    assert_eq!(records.len(), 2);
    // 压实：同 turn 取最新，仅保留 seq=2。
    let compacted = compact_records(records, 20);
    assert_eq!(compacted.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![2]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn append_repairs_torn_tail_line() {
    let dir = temp_dir("torn");
    std::fs::create_dir_all(&dir).unwrap();
    let sidecar = dir.join("s.jsonl");
    // 模拟上次写入中断：完整 JSON 行但缺尾部换行。
    std::fs::write(&sidecar, serde_json::to_string(&record(1, "t1")).unwrap()).unwrap();
    append_record(&sidecar, &record(2, "t2"), 20);
    let records = load_records(&sidecar);
    assert_eq!(
        records.iter().map(|r| r.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn append_at_threshold_compacts_and_rewrites() {
    let dir = temp_dir("compact");
    std::fs::create_dir_all(&dir).unwrap();
    let sidecar = dir.join("s.jsonl");
    // 预填超过阈值的无效大行（读取时被跳过），触发压实整写分支。
    std::fs::write(&sidecar, vec![b'x'; (COMPACT_THRESHOLD_BYTES + 1) as usize]).unwrap();
    append_record(&sidecar, &record(1, "t1"), 20);
    let records = load_records(&sidecar);
    assert_eq!(records.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![1]);
    assert!(std::fs::metadata(&sidecar).unwrap().len() < COMPACT_THRESHOLD_BYTES);
    let _ = std::fs::remove_dir_all(&dir);
}
