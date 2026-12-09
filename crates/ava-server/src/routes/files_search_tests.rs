//! `files_search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::fs;
use std::path::PathBuf;

/// 构造临时工作区根目录（按进程 id 隔离，测试结束由调用方清理）。
fn temp_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_files_search_{}_{}", std::process::id(), tag))
}

/// 建立固定测试树：
/// ```text
/// root/
/// ├── README.md
/// ├── main.rs
/// ├── src/
/// │   ├── lib.rs
/// │   └── util/
/// │       └── helper.ts
/// └── node_modules/
///     └── pkg/
///         └── index.js      ← 排除目录内，不应命中
/// ```
fn setup_tree(root: &Path) {
    fs::create_dir_all(root.join("src/util")).unwrap();
    fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    fs::write(root.join("README.md"), "# demo").unwrap();
    fs::write(root.join("main.rs"), "fn main() {}").unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(root.join("src/util/helper.ts"), "").unwrap();
    fs::write(root.join("node_modules/pkg/index.js"), "").unwrap();
}

fn paths(entries: &[FileSearchEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.path.as_str()).collect()
}

#[test]
#[serial]
fn empty_query_lists_root_children() {
    let root = temp_root("empty");
    setup_tree(&root);
    // 目录优先 + 字典序（大写 R 字节序在小写 m 之前）。
    let entries = search_workspace(&root, "", MAX_SEARCH_RESULTS);
    assert_eq!(
        paths(&entries),
        vec!["node_modules", "src", "README.md", "main.rs"]
    );
    assert_eq!(entries[0].r#type, "directory");
    // Windows 下过滤驱动可能延迟释放目录句柄导致 145（DirectoryNotEmpty），
    // 清理不属被测逻辑，尽力而为即可（对齐 uploads_tests 惯例）。
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn fuzzy_match_is_case_insensitive_subsequence() {
    let root = temp_root("fuzzy");
    setup_tree(&root);
    // "rme" 是 "readme.md" 的子序列（r→m→e）；"MAIN" 大小写不敏感命中 main.rs。
    assert_eq!(
        paths(&search_workspace(&root, "rme", MAX_SEARCH_RESULTS)),
        vec!["README.md"]
    );
    assert_eq!(
        paths(&search_workspace(&root, "MAIN", MAX_SEARCH_RESULTS)),
        vec!["main.rs"]
    );
    // Windows 下过滤驱动可能延迟释放目录句柄导致 145（DirectoryNotEmpty），
    // 清理不属被测逻辑，尽力而为即可（对齐 uploads_tests 惯例）。
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn recursive_search_finds_nested_and_skips_excluded_dirs() {
    let root = temp_root("recursive");
    setup_tree(&root);
    let entries = search_workspace(&root, "helper", MAX_SEARCH_RESULTS);
    assert_eq!(paths(&entries), vec!["src/util/helper.ts"]);
    // node_modules 为排除目录：其下文件不可见，目录本身也不作为候选。
    assert!(search_workspace(&root, "pkg", MAX_SEARCH_RESULTS).is_empty());
    assert!(search_workspace(&root, "index.js", MAX_SEARCH_RESULTS).is_empty());
    // Windows 下过滤驱动可能延迟释放目录句柄导致 145（DirectoryNotEmpty），
    // 清理不属被测逻辑，尽力而为即可（对齐 uploads_tests 惯例）。
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn results_are_deterministic_and_directories_first() {
    let root = temp_root("order");
    setup_tree(&root);
    // "m" 按名称子序列命中 main.rs / README.md（src/lib.rs 无 m 不命中）。
    let entries = search_workspace(&root, "m", MAX_SEARCH_RESULTS);
    assert_eq!(paths(&entries), vec!["README.md", "main.rs"]);
    let again = search_workspace(&root, "m", MAX_SEARCH_RESULTS);
    assert_eq!(entries, again);
    // Windows 下过滤驱动可能延迟释放目录句柄导致 145（DirectoryNotEmpty），
    // 清理不属被测逻辑，尽力而为即可（对齐 uploads_tests 惯例）。
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn results_are_truncated_to_max_results() {
    let root = temp_root("truncate");
    fs::create_dir_all(&root).unwrap();
    for i in 0..8 {
        fs::write(root.join(format!("note_{i}.txt")), "").unwrap();
    }
    let entries = search_workspace(&root, "note", 5);
    assert_eq!(entries.len(), 5);
    // Windows 下过滤驱动可能延迟释放目录句柄导致 145（DirectoryNotEmpty），
    // 清理不属被测逻辑，尽力而为即可（对齐 uploads_tests 惯例）。
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn fuzzy_matches_rejects_non_subsequence() {
    assert!(fuzzy_matches("rme", "readme.md"));
    assert!(!fuzzy_matches("rmz", "readme.md"));
    assert!(fuzzy_matches("", "anything"));
    assert!(fuzzy_matches("LIB", "lib.rs"));
}
