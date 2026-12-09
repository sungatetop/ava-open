//! `StoreMemoryProvider` — 记忆提示词与召回的具体实现（`MemoryProvider`
//! trait 由消费侧定义）。
//!
//! 会话开始快照记忆提示词与索引，
//! 每轮对用户消息做相关性召回（关键词回退，不依赖模型）。

use std::path::PathBuf;

use crate::memory::recall::keyword_relevant_memories;
use crate::memory::scan::scan_memory_files;
use crate::memory::store::MemoryStore;

/// 一条召回的（相关）记忆。
#[derive(Debug, Clone)]
pub struct MemoryHit {
    pub filename: String,
    pub description: String,
}

/// 记忆提供者：包装 `MemoryStore`，暴露引擎所需的三接口。
#[derive(Clone)]
pub struct StoreMemoryProvider {
    store: MemoryStore,
}

impl StoreMemoryProvider {
    pub fn new(store: MemoryStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &MemoryStore {
        &self.store
    }
}

impl StoreMemoryProvider {
    /// 记忆行为提示词（system prompt section）。
    pub fn memory_prompt(&self) -> Option<String> {
        Some(self.store.prompt())
    }

    /// 有界索引内容（user context message）。
    pub fn entrypoint(&self) -> Option<String> {
        self.store.entrypoint().ok().filter(|s| !s.trim().is_empty())
    }

    /// 对用户消息做相关性召回（关键词回退）。
    pub fn relevant_memories(&self, query: &str) -> Vec<MemoryHit> {
        let headers = match scan_memory_files(self.store.root()) {
            Ok(h) => h,
            Err(_) => return Vec::new(),
        };
        keyword_relevant_memories(query, &headers, &[])
            .into_iter()
            .map(|h| MemoryHit {
                filename: h.filename,
                description: h.description,
            })
            .collect()
    }

    /// 记忆文件绝对路径（供引擎读取完整内容）。
    pub fn memory_path(&self, filename: &str) -> PathBuf {
        self.store.root().join(filename)
    }
}
