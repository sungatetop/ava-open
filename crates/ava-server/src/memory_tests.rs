//! `memory` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::fs;
use std::path::PathBuf;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_srv_mem_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn store_for_roundtrip() {
    let data = tmpdir("data");
    let ws = tmpdir("ws");
    let s = MemoryService::new();
    let partition = UserPartition::public(&data);
    let store = s.store_for(&partition, &ws).unwrap();

    let path = store
        .save(
            "User Role",
            ava_harness::memory::MemoryType::User,
            "data scientist",
            "body",
        )
        .unwrap();
    assert!(path.exists());

    let headers = store.list().unwrap();
    assert_eq!(headers.len(), 1);

    let entrypoint = store.entrypoint().unwrap();
    assert!(entrypoint.contains("user-role.md"));

    store.delete("user-role.md").unwrap();
    assert!(store.load("user-role.md").unwrap().is_none());
}

#[test]
#[serial]
fn store_for_resolves_per_workspace_hash() {
    let data = tmpdir("data3");
    let ws_a = tmpdir("ws3a");
    let ws_b = tmpdir("ws3b");
    let s = MemoryService::new();
    let partition = UserPartition::public(&data);
    // 不同 workspace → 不同记忆根（哈希隔离）；与 transcript 共用 project_dir_for。
    let root_a = s.store_for(&partition, &ws_a).unwrap().root().to_path_buf();
    let root_b = s.store_for(&partition, &ws_b).unwrap().root().to_path_buf();
    assert_ne!(root_a, root_b);
    assert!(root_a.starts_with(data.join("projects")));
}

#[test]
#[serial]
fn store_global_is_data_dir_memory() {
    let data = tmpdir("data4");
    let s = MemoryService::new();
    let partition = UserPartition::public(&data);
    let root = s.store_global(&partition).unwrap().root().to_path_buf();
    assert_eq!(root, data.join("memory"));
}

#[test]
#[serial]
fn store_for_scope_routes_by_scope() {
    let data = tmpdir("data5");
    let ws = tmpdir("ws5");
    let s = MemoryService::new();
    let partition = UserPartition::public(&data);
    let project_root = s
        .store_for_scope(&partition, &ws, MemoryScope::Project)
        .unwrap()
        .root()
        .to_path_buf();
    let system_root = s
        .store_for_scope(&partition, &ws, MemoryScope::System)
        .unwrap()
        .root()
        .to_path_buf();
    assert!(project_root.starts_with(data.join("projects")));
    assert_eq!(system_root, data.join("memory"));
    // 系统级与工作区无关：不同 workspace 解析到同一全局根。
    let ws2 = tmpdir("ws5b");
    assert_eq!(
        s.store_for_scope(&partition, &ws2, MemoryScope::System)
            .unwrap()
            .root(),
        system_root
    );
}

#[test]
#[serial]
fn scope_parse_defaults_to_project() {
    assert_eq!(MemoryScope::parse(None), MemoryScope::Project);
    assert_eq!(MemoryScope::parse(Some("")), MemoryScope::Project);
    assert_eq!(MemoryScope::parse(Some("project")), MemoryScope::Project);
    assert_eq!(MemoryScope::parse(Some("SYSTEM")), MemoryScope::System);
    assert_eq!(MemoryScope::parse(Some("global")), MemoryScope::System);
    assert_eq!(MemoryScope::parse(Some("nonsense")), MemoryScope::Project);
}
