#![allow(deprecated)]
//! `search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::memory::types::MemoryType;
use crate::memory::{MemoryPaths, MemoryStore};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

fn store(name: &str) -> MemoryStore {
    let dir = std::env::temp_dir().join(format!("ava_memory_search_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = MemoryPaths::resolve(&dir, Path::new("/tmp/ws"), None).unwrap();
    MemoryStore::new(paths)
}

/// 显式设置文件 mtime（毫秒），让"最近优先"断言与写入时序解耦。
fn set_mtime(path: &Path, ms: u64) {
    let f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_millis(ms)).unwrap();
}

fn scan(s: &MemoryStore) -> Vec<MemoryHeader> {
    crate::memory::scan::scan_memory_files(s.root()).unwrap()
}

#[test]
fn body_keyword_hit_finds_content_recall_cannot() {
    let s = store("body_hit");
    s.save("Cloud Setup", MemoryType::Project, "infra notes", "the cluster runs on kubernetes with istio")
        .unwrap();
    s.save("User Role", MemoryType::User, "data scientist", "likes python").unwrap();
    let hits = search_memories("kubernetes", 5, &scan(&s));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].filename, "cloud-setup.md");
    assert!(hits[0].snippet.contains("kubernetes"));
    // 1 分 token 命中 + 2 分整串 substring 加分（整个 query 原样出现在正文）。
    assert_eq!(hits[0].score, 3);
}

#[test]
fn cjk_query_hits_body_via_substring() {
    let s = store("cjk");
    s.save("Dark Theme", MemoryType::User, "ui preference", "用户偏好使用深色主题与 Vim 键位").unwrap();
    let hits = search_memories("深色主题", 5, &scan(&s));
    assert_eq!(hits.len(), 1);
    // 1 分 token 命中 + 2 分整串 substring 加分。
    assert_eq!(hits[0].score, 3);
    assert!(hits[0].snippet.contains("深色主题"));
}

#[test]
fn empty_query_lists_recent_by_mtime() {
    let s = store("recent");
    let a = s.save("Alpha One", MemoryType::Project, "alpha", "alpha body").unwrap();
    let b = s.save("Beta Two", MemoryType::Project, "beta", "beta body").unwrap();
    set_mtime(&a, 1_000);
    set_mtime(&b, 2_000);
    let hits = search_memories("", 5, &scan(&s));
    let names: Vec<&str> = hits.iter().map(|h| h.filename.as_str()).collect();
    assert_eq!(names, ["beta-two.md", "alpha-one.md"]);
    assert!(hits.iter().all(|h| h.score == 0));
    // 纯空白 query 同样按最近列出；limit 生效。
    let hits = search_memories("   ", 1, &scan(&s));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].filename, "beta-two.md");
}

#[test]
fn limit_is_clamped() {
    let s = store("clamp");
    for i in 0..3 {
        s.save(&format!("Topic {i}"), MemoryType::Project, "common keyword", "body").unwrap();
    }
    // 0 → clamp 到 1；超出上限 → clamp 到 20（这里 3 条全部返回）。
    assert_eq!(search_memories("keyword", 0, &scan(&s)).len(), 1);
    assert_eq!(search_memories("keyword", 2, &scan(&s)).len(), 2);
    assert_eq!(search_memories("keyword", 100, &scan(&s)).len(), 3);
}

#[test]
fn no_match_returns_empty() {
    let s = store("no_match");
    s.save("Rust Tips", MemoryType::Feedback, "prefer clippy", "always run cargo clippy").unwrap();
    assert!(search_memories("kubernetes", 5, &scan(&s)).is_empty());
}

#[test]
fn rank_by_score_then_recency() {
    let s = store("rank");
    let newer = s.save("Alpha", MemoryType::Project, "deploy", "deploy the service").unwrap();
    let older = s.save("Beta", MemoryType::Project, "deploy rollback", "deploy day checklist").unwrap();
    set_mtime(&newer, 9_000);
    set_mtime(&older, 1_000);
    let hits = search_memories("deploy rollback", 5, &scan(&s));
    let names: Vec<&str> = hits.iter().map(|h| h.filename.as_str()).collect();
    // 高分（双 token 命中）优先；同分才按 mtime 新者优先。
    assert_eq!(names, ["beta.md", "alpha.md"]);
    assert_eq!(hits[0].score, 2);
    assert_eq!(hits[1].score, 1);
}

#[test]
fn snippet_window_anchors_at_hit() {
    let s = store("snippet");
    let body = format!("{} targetword tail", "x".repeat(300));
    s.save("Window", MemoryType::Project, "window", &body).unwrap();
    let hits = search_memories("targetword", 5, &scan(&s));
    assert_eq!(hits.len(), 1);
    let snippet = &hits[0].snippet;
    let idx = snippet.find("targetword").unwrap();
    // 窗口自命中位置向前取约 40 字符：39 个 'x' + 1 个分隔空格。
    assert_eq!(snippet[..idx].trim_end(), "x".repeat(39));
    assert!(snippet.chars().count() <= 160);
}

#[test]
fn description_only_hit_uses_body_head_snippet() {
    let s = store("desc_hit");
    s.save("Runbook", MemoryType::Reference, "kubernetes runbook", "see the ops wiki page").unwrap();
    let hits = search_memories("kubernetes", 5, &scan(&s));
    assert_eq!(hits.len(), 1);
    // 仅 description 命中、正文无命中 → snippet 为正文开头截断。
    assert_eq!(hits[0].snippet, "see the ops wiki page");
}

#[test]
fn clamp_constants_match_spec() {
    assert_eq!(DEFAULT_SEARCH_LIMIT, 5);
    assert_eq!(MAX_SEARCH_LIMIT, 20);
}
