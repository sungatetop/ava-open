//! `sidechain_gc` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::time::{Duration, SystemTime};

/// 临时项目布局：`<root>/projects/<dir>/subagents/*.jsonl` + 主会话 jsonl。
fn fixture(name: &str) -> std::path::PathBuf {
    let root =
        std::env::temp_dir().join(format!("ava_sidechain_gc_{}_{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write_sidecar(root: &Path, project: &str, name: &str) -> std::path::PathBuf {
    let dir = root.join("projects").join(project).join("subagents");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.jsonl"));
    std::fs::write(&path, "{}\n").unwrap();
    path
}

fn set_mtime(path: &Path, offset_ms: u64) {
    let file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(offset_ms))
        .unwrap();
}

#[test]
#[serial]
fn cascade_removal_deletes_only_own_sidecars_keeps_main_transcript() {
    let root = fixture("cascade");
    let session_path = root
        .join("projects")
        .join("p")
        .join("0x1a20c575102-00000000.jsonl");
    std::fs::create_dir_all(session_path.parent().unwrap()).unwrap();
    std::fs::write(&session_path, "{}\n").unwrap();
    // 归属本会话的身份 sidechain（前缀 = 主会话 id 前 8 位）。
    let own = write_sidecar(&root, "p", "named-0x1a20c5-explore");
    // 同项目其他会话的 sidechain 与一次性 sidechain：必须保留。
    let other = write_sidecar(&root, "p", "named-0x1a20ff-other");
    let oneoff = write_sidecar(&root, "p", "0x1a20deadbeef-00000001");
    assert!(own.exists() && other.exists() && oneoff.exists());

    remove_session_sidechains(&session_path);

    assert!(!own.exists(), "归属本会话的 sidechain 应被清理");
    assert!(other.exists(), "同项目其他会话的 sidechain 必须保留");
    assert!(oneoff.exists(), "一次性 sidechain 交由全局 GC，不在此误删");
    assert!(session_path.exists(), "main transcript must survive");
    // 目录不存在时静默。
    remove_session_sidechains(&session_path);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn gc_keeps_most_recent_sidecars_within_limit() {
    let root = fixture("limit");
    // 3 个 sidechain（跨 2 个项目目录），limit=2 → 删最旧 1 个。
    let oldest = write_sidecar(&root, "p1", "a_old");
    let mid = write_sidecar(&root, "p1", "a_mid");
    let newest = write_sidecar(&root, "p2", "a_new");
    set_mtime(&oldest, 1_000);
    set_mtime(&mid, 2_000);
    set_mtime(&newest, 3_000);

    gc_sidechains_with_limit(&UserPartition::public(&root), 2);

    assert!(!oldest.exists(), "oldest sidecar must be removed");
    assert!(
        mid.exists() && newest.exists(),
        "recent sidecars must survive"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn gc_noop_within_limit_or_missing_dir() {
    let root = fixture("noop");
    let a = write_sidecar(&root, "p1", "a");
    set_mtime(&a, 1_000);

    // 未超限不动。
    gc_sidechains_with_limit(&UserPartition::public(&root), 2);
    assert!(a.exists());

    // limit=0 → 全清。
    gc_sidechains_with_limit(&UserPartition::public(&root), 0);
    assert!(!a.exists());

    // projects 目录缺失静默返回。
    let empty = fixture("empty");
    gc_sidechains(&UserPartition::public(&empty));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&empty);
}
