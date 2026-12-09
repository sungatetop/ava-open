//! `index` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::path::PathBuf;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_idx_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn format_index_line_renders() {
    assert_eq!(
        format_index_line("User Role", "user_role.md", "user is a data scientist"),
        "- [User Role](user_role.md) — user is a data scientist"
    );
}

#[test]
fn truncate_by_lines() {
    let content = (0..250).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    let out = truncate_entrypoint(&content);
    assert!(out.contains("exceeds 200 lines"));
    assert!(out.lines().count() <= 202);
}

#[test]
fn truncate_by_bytes() {
    let line = "x".repeat(300);
    let content = std::iter::repeat_n(line, 100).collect::<Vec<_>>().join("\n");
    let out = truncate_entrypoint(&content);
    assert!(out.len() <= MAX_ENTRYPOINT_BYTES + 200);
}

#[test]
fn upsert_adds_and_replaces() {
    let dir = tmpdir("upsert");
    upsert_index_line(&dir, "a.md", "Title A", "hook a").unwrap();
    upsert_index_line(&dir, "b.md", "Title B", "hook b").unwrap();
    let content = read_entrypoint(&dir).unwrap();
    assert!(content.contains("a.md"));
    assert!(content.contains("b.md"));
    // 替换 a。
    upsert_index_line(&dir, "a.md", "Title A2", "hook a2").unwrap();
    let content = read_entrypoint(&dir).unwrap();
    assert!(content.contains("Title A2"));
    assert!(!content.contains("Title A]"));
    assert_eq!(content.lines().count(), 2);
}

#[test]
fn remove_drops_line() {
    let dir = tmpdir("remove");
    upsert_index_line(&dir, "a.md", "A", "h").unwrap();
    upsert_index_line(&dir, "b.md", "B", "h").unwrap();
    remove_index_line(&dir, "a.md").unwrap();
    let content = read_entrypoint(&dir).unwrap();
    assert!(!content.contains("a.md"));
    assert!(content.contains("b.md"));
}
