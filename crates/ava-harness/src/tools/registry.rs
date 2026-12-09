//! 工具注册表。

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use ava_providers::types::ToolDefinition;

use crate::tools::tool::ToolMetadata;

/// 工具的检索信息（供 `ToolSearch` 构建索引）。
///
/// `search_text` 是**专为检索拼接的文本**（名称 + 描述 + 额外关键词），与模型可见的
/// description 解耦，可含额外检索词而不污染模型可见定义。
#[derive(Debug, Clone)]
pub struct ToolSearchInfo {
    /// 工具名。
    pub name: String,
    /// 检索文本（名称 + 描述 + 关键词）。
    pub search_text: String,
    /// 检索命中的输出定义（完整 schema），供按需装配。
    pub definition: ToolDefinition,
}

/// 工具注册表。
#[async_trait]
pub trait ToolRegistry: Send + Sync {
    /// 所有工具定义（供 provider 下发）。
    fn schemas(&self) -> Vec<ToolDefinition>;

    /// 按名称查找完整工具定义（含 schema）。
    fn find_by_name(&self, name: &str) -> Option<ToolDefinition>;

    /// 按名称查找工具元数据。
    fn metadata(&self, name: &str) -> Option<ToolMetadata>;

    /// 全部工具的检索信息（供 ToolSearch 构建索引）。
    fn search_infos(&self) -> Vec<ToolSearchInfo>;

    /// 该注册表中指定工具是否**直接下发**（直出 schema）。
    ///
    /// 判定 = 全局核心名单（[`core_tools`]）∪ 注册表自身的**场景启用集**
    /// （群聊 / 智能体团队等场景工具仅在对应场景的注册表实例启用，实现
    /// "场景即名单"：注册即可见，非对应场景不可见）。默认实现仅查全局名单。
    ///
    /// 消费方：引擎工具下发过滤（`core_tool_defs`）、`ToolSearch` 的延迟池
    /// 过滤、`ToolSuggest` 的直出/延迟标签。
    ///
    /// [`core_tools`]: crate::tools::core_tools
    fn is_direct(&self, name: &str) -> bool {
        crate::tools::core_tools::is_core_tool(name)
    }

    /// 执行工具。
    async fn execute(&self, name: &str, arguments: Value) -> Result<Value, String>;
}

/// 便捷：把一组工具包装为 `Arc<dyn ToolRegistry>`。
pub fn arc_registry(registry: impl ToolRegistry + 'static) -> Arc<dyn ToolRegistry> {
    Arc::new(registry)
}

/// 白名单过滤注册表装饰器：仅暴露允许列表中的工具（编排 Agent 节点受控工具面）。
///
/// 语义：
/// - `allow` 模式：仅 `allowlist` 中的工具可见/可执行；
/// - `deny` 模式：默认面 = 全量减 `blocklist`（编排域高危工具，如子智能体调度 /
///   工作流执行——杜绝编排内递归拉起）。
///
/// 未列出的工具对模型不可见（`schemas`/`search_infos` 为空），执行时也直接拒绝
/// （双保险，防止模型幻觉调用不可见工具）。
pub struct FilteredRegistry {
    inner: Arc<dyn ToolRegistry>,
    allow: std::collections::HashSet<String>,
}

impl FilteredRegistry {
    /// 白名单模式：仅 `allowlist` 中的工具可用。
    pub fn allow(inner: Arc<dyn ToolRegistry>, allowlist: Vec<String>) -> Self {
        Self { inner, allow: allowlist.into_iter().collect() }
    }

    /// 黑名单模式：全量工具减 `blocklist`（编排默认面）。
    pub fn deny(inner: Arc<dyn ToolRegistry>, blocklist: &[&str]) -> Self {
        let allow = inner
            .search_infos()
            .into_iter()
            .map(|i| i.name)
            .filter(|n| !blocklist.contains(&n.as_str()))
            .collect();
        Self { inner, allow }
    }

    fn allowed(&self, name: &str) -> bool {
        self.allow.contains(name)
    }
}

#[async_trait]
impl ToolRegistry for FilteredRegistry {
    fn schemas(&self) -> Vec<ToolDefinition> {
        self.inner
            .schemas()
            .into_iter()
            .filter(|d| self.allowed(&d.name))
            .collect()
    }

    fn find_by_name(&self, name: &str) -> Option<ToolDefinition> {
        if !self.allowed(name) {
            return None;
        }
        self.inner.find_by_name(name)
    }

    fn metadata(&self, name: &str) -> Option<ToolMetadata> {
        if !self.allowed(name) {
            return None;
        }
        self.inner.metadata(name)
    }

    fn search_infos(&self) -> Vec<ToolSearchInfo> {
        self.inner
            .search_infos()
            .into_iter()
            .filter(|i| self.allowed(&i.name))
            .collect()
    }

    fn is_direct(&self, name: &str) -> bool {
        self.allowed(name) && self.inner.is_direct(name)
    }

    async fn execute(&self, name: &str, arguments: Value) -> Result<Value, String> {
        if !self.allowed(name) {
            return Err(format!("工具 {name} 不在当前节点的允许列表中"));
        }
        self.inner.execute(name, arguments).await
    }
}
