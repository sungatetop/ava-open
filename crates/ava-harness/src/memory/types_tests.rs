//! `types` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parse_memory_type_accepts_lowercase_and_rejects_unknown() {
    assert_eq!(parse_memory_type("user"), Some(MemoryType::User));
    assert_eq!(parse_memory_type("FEEDBACK"), Some(MemoryType::Feedback));
    assert_eq!(parse_memory_type("project"), Some(MemoryType::Project));
    assert_eq!(parse_memory_type("reference"), Some(MemoryType::Reference));
    assert_eq!(parse_memory_type("bogus"), None);
    assert_eq!(parse_memory_type(""), None);
}

#[test]
fn iso_time_formats() {
    assert_eq!(iso_time(0), "1970-01-01 00:00:00Z");
    // 2026-08-21 00:00:00Z
    let ms = 1_787_270_400_000;
    assert_eq!(iso_time(ms), "2026-08-21 00:00:00Z");
}

#[test]
fn manifest_line_renders() {
    let h = MemoryHeader {
        filename: "user_role.md".into(),
        file_path: PathBuf::from("/x/user_role.md"),
        mtime_ms: 0,
        description: "user is a data scientist".into(),
        memory_type: Some(MemoryType::User),
    };
    let line = h.manifest_line();
    assert!(line.starts_with("[user] user_role.md (1970-01-01 00:00:00Z): user is a data scientist"));
}
