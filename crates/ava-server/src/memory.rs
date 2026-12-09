//! 记忆服务（阶段 D，Task 8）—— 封装 `ava-memory` 文件式记忆存储。
//!
//! 纯文件（Markdown + 索引），
//! 无数据库。本模块为 ava-server 提供按会话工作区解析记忆库的门面
//! （M3 per-workspace：提取流水线 / 会话工具 / 注入 / HTTP API 统一 `store_for` 口径）。

use std::path::Path;

use ava_harness::memory::{MemoryPaths, MemoryStore};
use ava_harness::transcript::UserPartition;

/// 记忆服务错误。
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("memory: {0}")]
    Memory(#[from] ava_harness::memory::MemoryError),
}

pub type Result<T> = std::result::Result<T, MemoryError>;

/// 记忆范围：项目级（按工作区隔离，现状语义）与系统级（全局目录，跨工作区共享）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScope {
    Project,
    System,
}

impl MemoryScope {
    /// 解析请求携带的 scope；`None` / 空值 / 未知值一律回退项目级（向后兼容）。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("system") | Some("global") => Self::System,
            _ => Self::Project,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::System => "system",
        }
    }
}

/// 记忆服务门面（无状态）：所有消费点经 [`MemoryService::store_for`] 按显式
/// 用户分区 + 会话 workspace 解析 per-workspace 库。
#[derive(Debug, Clone, Default)]
pub struct MemoryService;

impl MemoryService {
    /// 构造服务（无状态：库解析完全由分区与工作区入参决定）。
    pub fn new() -> Self {
        Self
    }

    /// 按用户分区与会话工作区解析记忆库（M3 per-workspace：
    /// `<partition>/projects/<hash(ws)>/memory`）。
    ///
    /// `MemoryStore` 构造为纯路径计算（无 IO），即用即建、不缓存；workspace 须
    /// 已由调用方经 `canonical_workspace_root` 归一。
    pub fn store_for(&self, partition: &UserPartition, workspace: &Path) -> Result<MemoryStore> {
        let paths = MemoryPaths::resolve_in(partition, workspace, None)?;
        Ok(MemoryStore::new(paths))
    }

    /// 解析全局（系统级）记忆库：`<partition>/memory/`，与工作区无关。
    pub fn store_global(&self, partition: &UserPartition) -> Result<MemoryStore> {
        let paths = MemoryPaths::global_in(partition)?;
        Ok(MemoryStore::new(paths))
    }

    /// 按 scope 解析记忆库（项目级 per-workspace / 系统级全局目录）。
    pub fn store_for_scope(
        &self,
        partition: &UserPartition,
        workspace: &Path,
        scope: MemoryScope,
    ) -> Result<MemoryStore> {
        match scope {
            MemoryScope::Project => self.store_for(partition, workspace),
            MemoryScope::System => self.store_global(partition),
        }
    }
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
