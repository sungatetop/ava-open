//! `recall` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::path::PathBuf;

fn header(name: &str, desc: &str) -> MemoryHeader {
    MemoryHeader {
        filename: name.into(),
        file_path: PathBuf::from(name),
        mtime_ms: 0,
        description: desc.into(),
        memory_type: None,
    }
}

#[test]
fn parse_selection_extracts_json() {
    let text = "Here is the result:\n{\"selected_memories\": [\"a.md\", \"b.md\"]}";
    let r = parse_selection(text).unwrap();
    assert_eq!(r.selected_memories, vec!["a.md", "b.md"]);
}

#[test]
fn parse_selection_empty_array() {
    let r = parse_selection("{\"selected_memories\": []}").unwrap();
    assert!(r.selected_memories.is_empty());
}

#[test]
fn keyword_fallback_filters_and_ranks() {
    let headers = vec![
        header("user_role.md", "user is a data scientist"),
        header("feedback_db.md", "do not mock the database"),
        header("project_x.md", "release freeze"),
    ];
    let surfaced = vec!["user_role.md".to_string()];
    let out = keyword_relevant_memories("database mock", &headers, &surfaced);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].filename, "feedback_db.md");
}

#[test]
fn keyword_fallback_respects_already_surfaced() {
    let headers = vec![header("a.md", "database stuff")];
    let out = keyword_relevant_memories("database", &headers, &["a.md".to_string()]);
    assert!(out.is_empty());
}
