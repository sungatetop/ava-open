//! `observation` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::types::{ObservationEvent, SkillLearningScope};
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn opts() -> ObservationStoreOptions {
    let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    ObservationStoreOptions {
        root_dir: Some(std::env::temp_dir().join(format!(
            "ava_sl_obs_{}_{}",
            std::process::id(),
            n
        ))),
        project_id: Some("test-proj".into()),
        scope: Some(SkillLearningScope::Project),
        max_field_length: None,
        archive_threshold_bytes: None,
    }
}

#[test]
fn scrub_redacts_secrets() {
    let s = scrub_text(
        Some("token sk-ant-abc12345678901234567 and a@b.com api_key=SECRETVAL"),
        1000,
    );
    let s = s.unwrap();
    assert!(!s.contains("sk-ant-abc"));
    assert!(!s.contains("a@b.com"));
    assert!(!s.contains("SECRETVAL"));
    assert!(s.contains("[REDACTED]"));
}

#[test]
fn scrub_truncates_long() {
    let long = "x".repeat(10_000);
    let s = scrub_text(Some(&long), 100).unwrap();
    assert!(s.contains("[TRUNCATED"));
    assert!(s.contains("sha256="));
}

#[test]
fn append_and_read_roundtrip() {
    let o = opts();
    let obs = SkillObservation {
        id: "obs-1".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
        event: ObservationEvent::UserMessage,
        session_id: "s1".into(),
        project_id: "test-proj".into(),
        project_name: "Test".into(),
        cwd: "/tmp".into(),
        tool_name: None,
        tool_input: None,
        tool_output: None,
        message_text: Some("hello".into()),
        outcome: None,
        source: Some("hook".into()),
        turn: Some(1),
        content_hash: None,
    };
    append_observation(obs, Some(&o)).unwrap();
    let all = read_observations(Some(&o));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].message_text.as_deref(), Some("hello"));
}

#[test]
fn read_tolerates_corrupt_lines() {
    let o = opts();
    let path = get_observation_file_path(Some(&o));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{corrupt}\n").unwrap();
    let all = read_observations(Some(&o));
    assert!(all.is_empty());
}

fn obs_for(id: &str, text: Option<String>, ts: &str) -> SkillObservation {
    SkillObservation {
        id: id.into(),
        timestamp: ts.into(),
        event: ObservationEvent::UserMessage,
        session_id: "s1".into(),
        project_id: "test-proj".into(),
        project_name: "Test".into(),
        cwd: "/tmp".into(),
        tool_name: None,
        tool_input: None,
        tool_output: None,
        message_text: text,
        outcome: None,
        source: Some("hook".into()),
        turn: Some(1),
        content_hash: None,
    }
}

#[test]
fn scrub_computes_content_hash() {
    let a = scrub_observation(obs_for("a", Some("hello".into()), "2026-01-01T00:00:00Z"), 1000);
    let b = scrub_observation(obs_for("b", Some("hello".into()), "2026-01-01T00:00:00Z"), 1000);
    let c = scrub_observation(obs_for("c", Some("other".into()), "2026-01-01T00:00:00Z"), 1000);
    assert_eq!(a.content_hash, b.content_hash);
    assert_ne!(a.content_hash, c.content_hash);
}

#[test]
fn append_drops_oversized_observation() {
    let o = ObservationStoreOptions {
        max_field_length: Some(100_000),
        ..opts()
    };
    let path = get_observation_file_path(Some(&o));
    append_observation(obs_for("small", Some("hi".into()), "2026-01-01T00:00:00Z"), Some(&o))
        .unwrap();
    append_observation(
        obs_for("big", Some("x".repeat(70 * 1024)), "2026-01-01T00:00:00Z"),
        Some(&o),
    )
    .unwrap();
    let all = read_observations(Some(&o));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, "small");
    assert!(path.exists());
}

#[test]
fn append_archives_when_threshold_reached() {
    let o = ObservationStoreOptions {
        archive_threshold_bytes: Some(1),
        ..opts()
    };
    append_observation(obs_for("a", Some("first".into()), "2026-01-01T00:00:00Z"), Some(&o))
        .unwrap();
    // 文件已达阈值（1 字节），本次写入先触发归档。
    append_observation(obs_for("b", Some("second".into()), "2026-01-02T00:00:00Z"), Some(&o))
        .unwrap();
    let archive_dir = get_observation_file_path(Some(&o))
        .parent()
        .unwrap()
        .join("observations.archive");
    let archived: Vec<_> = std::fs::read_dir(&archive_dir).unwrap().flatten().collect();
    assert_eq!(archived.len(), 1);
    let all = read_observations(Some(&o));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, "b");
}

#[test]
fn purge_removes_old_keeps_corrupt() {
    let o = opts();
    let path = get_observation_file_path(Some(&o));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    append_observation(
        obs_for("old", Some("old".into()), "2026-01-01T00:00:00Z"),
        Some(&o),
    )
    .unwrap();
    append_observation(
        obs_for("new", Some("new".into()), &crate::instinct::unix_to_iso(now_ms() / 1000)),
        Some(&o),
    )
    .unwrap();
    // 追加一行损坏 JSON（应原样保留）。
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(b"{corrupt}\n").unwrap();
    // Windows 上 rename 替换仍被打开句柄的文件会 Access Denied，先关闭。
    drop(f);

    let purged = purge_old_observations(30, Some(&o)).unwrap();
    assert_eq!(purged, 1);
    let all = read_observations(Some(&o));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, "new");
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(content.contains("{corrupt}"));
}

#[test]
fn purge_noop_when_nothing_expired() {
    let o = opts();
    append_observation(
        obs_for("new", Some("new".into()), &crate::instinct::unix_to_iso(now_ms() / 1000)),
        Some(&o),
    )
    .unwrap();
    assert_eq!(purge_old_observations(30, Some(&o)).unwrap(), 0);
    assert_eq!(read_observations(Some(&o)).len(), 1);
}
