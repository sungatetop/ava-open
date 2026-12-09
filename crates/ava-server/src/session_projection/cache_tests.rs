//! cache 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::transcript::projection::ProjectionKey;
use serde_json::json;
use serial_test::serial;
use std::collections::BTreeMap;

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_projection_cache_{}_{}",
        std::process::id(),
        name
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn fixture_snapshot(seq: u64) -> ProjectionSnapshot {
    let mut values = BTreeMap::new();
    values.insert(
        ProjectionKey::ContextUsage,
        json!({"used_tokens": 100, "max_tokens": 200000, "used_percent": 0}),
    );
    values.insert(
        ProjectionKey::TurnStats,
        json!({"turns_executed": 3, "tokens_used": 100}),
    );
    ProjectionSnapshot {
        as_of_seq: seq,
        values,
    }
}

/// 写 transcript（仅用于行数口径：行内容无需合法 TranscriptItem JSON）。
fn write_transcript(path: &Path, lines: &[&str]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, lines.join("\n") + "\n").unwrap();
}

#[test]
#[serial]
fn save_then_load_roundtrip_returns_same_snapshot() {
    let root = temp_root("roundtrip");
    let transcript = root.join("proj").join("s1.jsonl");
    write_transcript(&transcript, &["a", "b", "c"]);
    let saved = fixture_snapshot(3);
    save(&saved, &transcript, "s1").unwrap();
    let loaded = load_valid(&transcript, "s1").expect("缓存应命中");
    // 整体对象相等断言（经 JSON 序列化比较，避免 Snapshot 未实现 PartialEq）。
    assert_eq!(
        serde_json::to_value(&loaded).unwrap(),
        serde_json::to_value(&saved).unwrap()
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn watermark_mismatch_discards_cache() {
    let root = temp_root("mismatch");
    let transcript = root.join("proj").join("s1.jsonl");
    write_transcript(&transcript, &["a", "b"]);
    save(&fixture_snapshot(3), &transcript, "s1").unwrap();
    // transcript 追加后水位不匹配 → 未命中（调用方走重放回写）。
    assert!(load_valid(&transcript, "s1").is_none());
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn missing_transcript_discards_cache() {
    let root = temp_root("no_transcript");
    let transcript = root.join("proj").join("s1.jsonl");
    save(&fixture_snapshot(0), &transcript, "s1").unwrap();
    // transcript 缺失 → 行数无法确定 → 未命中。
    assert!(load_valid(&transcript, "s1").is_none());
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn corrupt_cache_file_discards() {
    let root = temp_root("corrupt");
    let transcript = root.join("proj").join("s1.jsonl");
    write_transcript(&transcript, &["a"]);
    let dir = cache_dir(&transcript, "s1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(STATE_FILE), "not-json{").unwrap();
    assert!(load_valid(&transcript, "s1").is_none());
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn version_mismatch_discards_cache() {
    let root = temp_root("version");
    let transcript = root.join("proj").join("s1.jsonl");
    write_transcript(&transcript, &["a"]);
    let dir = cache_dir(&transcript, "s1");
    fs::create_dir_all(&dir).unwrap();
    let stale = json!({"version": 999, "as_of_seq": 1, "values": {}});
    fs::write(dir.join(STATE_FILE), serde_json::to_string(&stale).unwrap()).unwrap();
    assert!(load_valid(&transcript, "s1").is_none());
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn empty_lines_are_not_counted_as_items() {
    let root = temp_root("empty_lines");
    let transcript = root.join("proj").join("s1.jsonl");
    write_transcript(&transcript, &["a", "", "b", "  ", "c"]);
    // 口径对齐 read_items：非空行数 = 3（跳过空白行），按 3 落盘应命中。
    save(&fixture_snapshot(3), &transcript, "s1").unwrap();
    assert!(load_valid(&transcript, "s1").is_some());
    // 若按含空行的总行数（5）落盘则不命中，验证口径没有被放宽。
    let snapshot = fixture_snapshot(5);
    save(&snapshot, &transcript, "s1").unwrap();
    assert!(load_valid(&transcript, "s1").is_none());
    fs::remove_dir_all(&root).ok();
}
