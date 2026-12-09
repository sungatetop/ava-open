//! `spill` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::SpillStore;
use crate::jobs::types::{JobId, SessionId};

fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_spill_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn owner() -> SessionId {
    SessionId::new("0xspill-test-00000001")
}

#[test]
fn write_creates_file_under_owner_dir() {
    let root = temp_root("write");
    let store = SpillStore::new(&root);
    let path = store
        .write(&owner(), &JobId::parse("bash-2").unwrap(), "hello\nworld")
        .expect("write should succeed");
    assert_eq!(path, root.join("0xspill-test-00000001").join("bash-2.log"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\nworld");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn write_failure_returns_none_without_panic() {
    // root 之下放置一个**文件**占位同名目录，create_dir_all 必然失败。
    let root = temp_root("blocked");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("0xspill-test-00000001"), "blocker").unwrap();
    let store = SpillStore::new(&root);
    assert!(store.write(&owner(), &JobId::parse("bash-1").unwrap(), "x").is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn remove_owner_deletes_directory_tree() {
    let root = temp_root("remove");
    let store = SpillStore::new(&root);
    store.write(&owner(), &JobId::parse("bash-1").unwrap(), "a").unwrap();
    store.write(&owner(), &JobId::parse("bash-2").unwrap(), "b").unwrap();
    let dir = root.join("0xspill-test-00000001");
    assert!(dir.is_dir());
    store.remove_owner(&owner());
    assert!(!dir.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn remove_owner_tolerates_missing_directory() {
    let root = temp_root("missing");
    SpillStore::new(&root).remove_owner(&owner());
    let _ = std::fs::remove_dir_all(&root);
}
