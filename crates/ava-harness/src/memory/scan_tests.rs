//! `scan` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::fs;
use std::path::PathBuf;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_scan_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn scans_md_files_and_excludes_entrypoint() {
    let dir = tmpdir("scan");
    fs::write(dir.join("user_role.md"), "---\nname: R\ndescription: data scientist\ntype: user\n---\nbody").unwrap();
    fs::write(dir.join("MEMORY.md"), "- [R](user_role.md) — x").unwrap();
    fs::write(dir.join("notes.txt"), "not a memory").unwrap();
    let headers = scan_memory_files(&dir).unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].filename, "user_role.md");
    assert_eq!(headers[0].description, "data scientist");
    assert_eq!(headers[0].memory_type, Some(crate::memory::MemoryType::User));
}

#[test]
fn sorts_by_mtime_newest_first() {
    let dir = tmpdir("sort");
    fs::write(dir.join("old.md"), "---\ndescription: old\ntype: user\n---\nb").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(dir.join("new.md"), "---\ndescription: new\ntype: user\n---\nb").unwrap();
    let headers = scan_memory_files(&dir).unwrap();
    assert_eq!(headers[0].filename, "new.md");
}

#[test]
fn manifest_formats() {
    let dir = tmpdir("manifest");
    fs::write(dir.join("a.md"), "---\ndescription: hi\ntype: feedback\n---\nb").unwrap();
    let headers = scan_memory_files(&dir).unwrap();
    let manifest = format_memory_manifest(&headers);
    assert!(manifest.contains("[feedback] a.md"));
    assert!(manifest.contains("hi"));
}

#[test]
fn snapshot_and_diff_counts() {
    let dir = tmpdir("snapshot");
    fs::write(dir.join("a.md"), "one").unwrap();
    fs::write(dir.join("MEMORY.md"), "index").unwrap();
    let before = snapshot_files(&dir).unwrap();
    assert_eq!(before.len(), 1, "MEMORY.md 不入快照");

    fs::write(dir.join("a.md"), "one changed").unwrap();
    fs::write(dir.join("b.md"), "two").unwrap();
    fs::remove_file(dir.join("MEMORY.md")).unwrap();
    let after = snapshot_files(&dir).unwrap();
    let (changed, deleted) = diff_files(&before, &after);
    assert_eq!((changed, deleted), (2, 0), "MEMORY.md 删除不计入差异");
}
