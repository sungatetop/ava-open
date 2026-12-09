#![allow(deprecated)]
//! `store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::path::Path;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_store_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn store(name: &str) -> MemoryStore {
    let data = tmpdir(name);
    let paths = MemoryPaths::resolve(&data, Path::new("/tmp/ws"), None).unwrap();
    MemoryStore::new(paths)
}

#[test]
fn save_writes_file_and_index() {
    let s = store("save");
    let path = s.save("User Role", MemoryType::User, "data scientist", "body").unwrap();
    assert!(path.exists());
    let entrypoint = s.entrypoint().unwrap();
    assert!(entrypoint.contains("user-role.md"));
    let loaded = s.load("user-role.md").unwrap().unwrap();
    assert_eq!(loaded.name, "User Role");
    assert_eq!(loaded.memory_type, Some(MemoryType::User));
    assert_eq!(loaded.body.trim(), "body");
}

#[test]
fn list_returns_headers() {
    let s = store("list");
    s.save("Feedback One", MemoryType::Feedback, "do not mock db", "b").unwrap();
    let headers = s.list().unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].memory_type, Some(MemoryType::Feedback));
}

#[test]
fn delete_removes_file_and_index() {
    let s = store("delete");
    s.save("Proj", MemoryType::Project, "freeze", "b").unwrap();
    s.delete("proj.md").unwrap();
    assert!(!s.root().join("proj.md").exists());
    assert!(!s.entrypoint().unwrap().contains("proj.md"));
}
