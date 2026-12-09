//! `present` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::workspace::canonicalize_or;

/// 临时工作目录（测试结束不清理也无害：temp_dir 下按 pid 隔离）。
fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_present_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    canonicalize_or(dir)
}

fn present(ws: &Workspace, files: Value) -> Result<Vec<Value>, String> {
    run_present(ws, &serde_json::json!({ "files": files }))
}

#[test]
fn presents_existing_file_with_display_and_description() {
    let root = tmpdir("ok");
    std::fs::write(root.join("report.md"), "# hi").unwrap();
    let ws = Workspace::new(&root);
    let files = present(&ws, serde_json::json!([{ "path": "report.md", "description": "周报" }]))
        .expect("present should succeed");
    assert_eq!(
        files,
        vec![serde_json::json!({
            "path": root.join("report.md").to_string_lossy(),
            "display": "report.md",
            "description": "周报",
        })]
    );
}

#[test]
fn rejects_directory() {
    let root = tmpdir("dir");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let ws = Workspace::new(&root);
    let err = present(&ws, serde_json::json!([{ "path": "sub" }])).unwrap_err();
    assert!(err.contains("not a regular file"));
}

#[test]
fn rejects_missing_file() {
    let ws = Workspace::new(tmpdir("missing"));
    let err = present(&ws, serde_json::json!([{ "path": "nope.txt" }])).unwrap_err();
    assert!(err.contains("file not found"));
}

#[test]
fn rejects_escape() {
    let ws = Workspace::new(tmpdir("esc"));
    let err = present(&ws, serde_json::json!([{ "path": "../outside.txt" }])).unwrap_err();
    assert!(err.contains("escapes the workspace"));
}

#[test]
fn rejects_empty_and_oversized_batches() {
    let ws = Workspace::new(tmpdir("count"));
    assert!(present(&ws, serde_json::json!([])).unwrap_err().contains("1 to 4"));
    let five: Vec<_> = (0..5).map(|i| serde_json::json!({ "path": format!("{i}.txt") })).collect();
    assert!(present(&ws, Value::Array(five)).unwrap_err().contains("1 to 4"));
}

#[test]
fn rejects_blank_path() {
    let ws = Workspace::new(tmpdir("blank"));
    let err = present(&ws, serde_json::json!([{ "path": "  " }])).unwrap_err();
    assert!(err.contains("non-empty string"));
}
