//! `spill_gc` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serial_test::serial;
use std::time::{Duration, SystemTime};

/// 临时 spill 布局：`<root>/spill/<owner>/`。
fn fixture(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("ava_spill_gc_{}_{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write_spill(root: &Path, owner: &str, name: &str) -> std::path::PathBuf {
    let dir = root.join("spill").join(owner);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, "omitted full output\n").unwrap();
    path
}

fn set_mtime(path: &Path, offset_ms: u64) {
    let file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(offset_ms))
        .unwrap();
}

#[test]
#[serial]
fn gc_keeps_most_recent_owners_within_limit() {
    let root = fixture("limit");
    // 3 个 owner 目录，limit=2 → 删最旧 1 个（按文件 mtime 排序）。
    let oldest = write_spill(&root, "sess-old", "a.txt");
    let mid = write_spill(&root, "sess-mid", "a.txt");
    let newest = write_spill(&root, "sess-new", "a.txt");
    set_mtime(&oldest, 1_000);
    set_mtime(&mid, 2_000);
    set_mtime(&newest, 3_000);

    gc_spill_owners_with_limit(&root.join("spill"), 2);

    assert!(
        !root.join("spill").join("sess-old").exists(),
        "oldest owner dir must be removed"
    );
    assert!(
        root.join("spill").join("sess-mid").exists()
            && root.join("spill").join("sess-new").exists(),
        "recent owner dirs must survive"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn gc_noop_within_limit_or_missing_root_or_stray_files() {
    let root = fixture("noop");
    let a = write_spill(&root, "sess-a", "a.txt");
    set_mtime(&a, 1_000);

    // 未超限不动。
    gc_spill_owners_with_limit(&root.join("spill"), 2);
    assert!(root.join("spill").join("sess-a").exists());

    // limit=0 → 全清。
    gc_spill_owners_with_limit(&root.join("spill"), 0);
    assert!(!root.join("spill").join("sess-a").exists());

    // spill 根缺失静默返回。
    gc_spill_owners(&fixture("empty"));

    // 散落文件（非 owner 目录）不参与计数也不被误删。
    let stray = root.join("spill").join("loose.txt");
    std::fs::write(&stray, "x").unwrap();
    gc_spill_owners_with_limit(&root.join("spill"), 0);
    assert!(stray.exists(), "stray files must survive GC");

    let _ = std::fs::remove_dir_all(&root);
}
