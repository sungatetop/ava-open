#![allow(deprecated)]
//! 集成测试：保存 → 索引 → 召回 → 注入 闭环。
//!
//! 使用真实临时目录 + `StoreMemoryProvider`（关键词回退），验证跨模块协作。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use ava_harness::memory::{MemoryPaths, MemoryStore, MemoryType, StoreMemoryProvider};

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_it_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn store(name: &str) -> MemoryStore {
    let data = tmpdir(name);
    let paths = MemoryPaths::resolve(&data, Path::new("/tmp/ws"), None).expect("resolve paths");
    MemoryStore::new(paths)
}

#[test]
fn save_to_recall_to_inject_closed_loop() {
    let s = store("loop");
    // 保存两条记忆。
    s.save("User Role", MemoryType::User, "user is a data scientist", "body1").unwrap();
    s.save("Feedback DB", MemoryType::Feedback, "do not mock the database", "body2").unwrap();

    // 索引包含两条。
    let entrypoint = s.entrypoint().unwrap();
    assert!(entrypoint.contains("user-role.md"));
    assert!(entrypoint.contains("feedback-db.md"));

    // 提供者：提示词 + 索引 + 召回。
    let provider = StoreMemoryProvider::new(s);
    let prompt = provider.memory_prompt().unwrap();
    assert!(prompt.contains("## How to save memories"));
    assert!(provider.entrypoint().unwrap().contains("feedback-db.md"));

    // 召回：query 命中 feedback。
    let hits = provider.relevant_memories("how should I test the database?");
    assert!(!hits.is_empty());
    assert!(hits.iter().any(|h| h.filename == "feedback-db.md"));

    // 记忆文件可被读取（供引擎注入完整内容）。
    let path = provider.memory_path("feedback-db.md");
    assert!(path.exists());
}

#[test]
fn provider_memory_hit_exposes_filename_and_description() {
    let s = store("hit");
    s.save("Proj Freeze", MemoryType::Project, "release freeze starts thursday", "b").unwrap();
    let provider = StoreMemoryProvider::new(s);
    let hits = provider.relevant_memories("when is the release freeze?");
    assert!(hits.iter().any(|h| h.description.contains("release freeze")));
}
