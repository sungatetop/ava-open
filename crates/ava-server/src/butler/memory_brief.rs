//! butler 委派记忆注入（FR-9.2 + A2-2）：派发 worker 前检索与任务相关的
//! 记忆，生成一段简短摘要作为委派 context 注入 worker 会话。
//!
//! 检索范围：全局（系统级）库 + `project_roots` 各工作区的项目库——butler
//! 会话工作区（A2-2 `[butler]` 教训沉淀落点）与委派工作区（worker 记忆同库
//! 共享）。检索是纯确定性的（[`ava_harness::memory::search_memories`]，无
//! LLM）：全库为空 / 任务无命中 / 解析失败一律返回 `None`（降级为不注入，
//! 委派流程永不因记忆层阻塞）；单库缺失或扫描失败不阻断其余库。

use std::path::{Path, PathBuf};

use ava_harness::memory::{scan_memory_files, search_memories};
use ava_harness::transcript::UserPartition;

use crate::memory::MemoryService;

/// 检索条数上限（取最相关的若干条）。
const RECALL_LIMIT: usize = 3;
/// 单条 snippet 截断长度（字符数）。
const SNIPPET_MAX_CHARS: usize = 120;
/// 摘要整体截断长度（字符数）。
pub(crate) const BRIEF_MAX_CHARS: usize = 1200;

/// 为委派任务生成记忆摘要；无可注入内容（空库 / 无命中 / 失败）返回 `None`。
pub(crate) fn recall_for_task(
    memory: &MemoryService,
    partition: &UserPartition,
    task: &str,
    project_roots: &[&Path],
) -> Option<String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(store) = memory.store_global(partition) {
        roots.push(store.root().to_path_buf());
    }
    for ws in project_roots {
        if let Ok(store) = memory.store_for(partition, ws) {
            let root = store.root().to_path_buf();
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    let mut headers = Vec::new();
    for root in &roots {
        if let Ok(h) = scan_memory_files(root) {
            headers.extend(h);
        }
    }
    if headers.is_empty() {
        return None;
    }
    let hits = search_memories(task, RECALL_LIMIT, &headers);
    if hits.is_empty() {
        return None;
    }
    let mut brief =
        String::from("【记忆参考】以下是与任务相关的记忆（全局与项目库），执行时参考：\n");
    for hit in hits {
        let snippet: String = hit.snippet.chars().take(SNIPPET_MAX_CHARS).collect();
        let description = if hit.description.is_empty() {
            "(无描述)".to_string()
        } else {
            hit.description
        };
        brief.push_str(&format!(
            "- {}：{}\n  {}",
            hit.filename, description, snippet
        ));
        brief.push('\n');
    }
    let truncated: String = brief.chars().take(BRIEF_MAX_CHARS).collect();
    (!truncated.is_empty()).then_some(truncated)
}

#[cfg(test)]
#[path = "memory_brief_tests.rs"]
mod tests;
