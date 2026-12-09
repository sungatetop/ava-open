//! 统一工具注册表（对齐 pi `_toolRegistry`，设计
//! `docs/ava-harness/design/ava-harness-tool-registration-alignment.md` §5.5）。
//!
//! pi 语义：注册 = `Map<name, AgentTool>` 赋值，多源合并、同名**后写覆盖**
//! （custom 覆盖 builtin）；激活 = 按名选集，**仅注册表内名字生效（未知名
//! 忽略）**，叠加白/黑名单门控。ava 对应：`assembly/tools.rs::build_registry`
//! 按 builtin → extra → production → orchestration → mcp/plugin 顺序注册
//! （动态源覆盖同名 builtin，与 pi custom 覆盖 builtin 一致），
//! [`ToolRegistry::resolve_active`] 产出 `AgentContext.tools`。
//!
//! 实现取 `Vec<RegisteredTool>` 而非 IndexMap：工具面 ~50 量级、注册/查名
//! 仅发生在每次 assemble，O(n) 足够且避免为排序语义引入新依赖；可观察语义
//! （插入序、同名覆盖保持原插入位）与 IndexMap 一致。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ava_harness::tool::AgentTool;
use ava_harness::tools::ToolMetadata;

/// 工具来源（对齐 pi sourceInfo：builtin/extension/sdk）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSource {
    /// ava-toolkit 内置工具（含会话 shell 覆盖）+ 视觉门控工具。
    Builtin,
    /// 与工作空间无关的共享工具（browser/memory/skills 等）+ 会话级附加工具。
    Extra,
    /// 生产对齐面：creative / goal / workflow / 编排运行 / WebFetch / API 搜索。
    Production,
    /// 编排/专家工具（SpawnAgent/Worker/TaskStatus 与专家族；仅主装配）。
    Orchestration,
    /// MCP 动态工具（会话构建时装配）。
    Mcp,
    /// 插件 MCP 工具。
    Plugin,
    /// 运行期交互载体（AskUserQuestion 等装配后按名替换的版本）。
    Interactive,
    /// 工具搜索元工具（ToolSearch/ExecuteDeferredTool；发现式装配注入）。
    Meta,
}

/// 注册表条目：工具实例 + 来源 + 审批元数据（原 metadata 侧表并入条目）。
pub struct RegisteredTool {
    pub tool: Arc<dyn AgentTool>,
    pub source: ToolSource,
    /// `Tool::metadata()` 口径（审批桥 `effective_metadata` 评估用）。
    pub metadata: ToolMetadata,
}

/// 工具查询条目（G7，对齐 pi `getAllTools` 返回面：name/description/schema/
/// snippet/source）。
pub struct ToolInfo {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
    /// Available tools 分节一行简介（`AgentTool::prompt_snippet`）。
    pub snippet: Option<String>,
    pub source: ToolSource,
}

/// 统一工具注册表：保插入序（对齐 pi Map）；同名**后写覆盖**（对齐 pi
/// `Map.set`，覆盖保持原插入位）。
#[derive(Default)]
pub struct ToolRegistry {
    entries: Vec<RegisteredTool>,
}

impl ToolRegistry {
    /// 注册工具：同名后写覆盖；metadata 随工具自带（[`AgentTool::metadata`]）。
    pub fn register(&mut self, tool: Arc<dyn AgentTool>, source: ToolSource) {
        let metadata = tool.metadata();
        let name = tool.definition().name;
        let entry = RegisteredTool {
            tool,
            source,
            metadata,
        };
        match self
            .entries
            .iter_mut()
            .find(|e| e.tool.definition().name == name)
        {
            Some(slot) => *slot = entry,
            None => self.entries.push(entry),
        }
    }

    /// 按名查询。
    pub fn get(&self, name: &str) -> Option<&RegisteredTool> {
        self.entries
            .iter()
            .find(|e| e.tool.definition().name == name)
    }

    /// 注册表内全部工具名（插入序）。
    pub fn names(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| e.tool.definition().name)
            .collect()
    }

    /// 全量快照（插入序；不受门控约束）。
    pub fn snapshot(&self) -> Vec<Arc<dyn AgentTool>> {
        self.entries.iter().map(|e| Arc::clone(&e.tool)).collect()
    }

    /// 按名选集 + 门控过滤（对齐 `setActiveToolsByName` 的选集语义）：
    /// - `names` 为空（`None`）= 注册表全集（受门控约束）；
    /// - 未知名忽略（对齐 pi：Only tools in the registry can be enabled）；
    /// - `allowed` 白名单 / `excluded` 黑名单叠加过滤。
    pub fn resolve_active(
        &self,
        names: Option<&[String]>,
        allowed: Option<&HashSet<String>>,
        excluded: &HashSet<String>,
    ) -> Vec<Arc<dyn AgentTool>> {
        let selected = names.map(|ns| ns.iter().collect::<HashSet<&String>>());
        self.entries
            .iter()
            .filter(|e| {
                let name = e.tool.definition().name;
                selected.as_ref().is_none_or(|sel| sel.contains(&name))
                    && allowed.as_ref().is_none_or(|set| set.contains(&name))
                    && !excluded.contains(&name)
            })
            .map(|e| Arc::clone(&e.tool))
            .collect()
    }

    /// 动态源合并（§5.7，对齐 pi `runtime.refreshTools`）：显式激活名集 ∪
    /// 注册表动态源（Mcp/Plugin）工具名——MCP/插件新增工具自动激活，注册表
    /// 重建后消失的动态名自然失效（不在注册表内）。选集原样前置，动态名按
    /// 注册表序去重追加；仅在装配时重算，不回写会话态。
    pub fn merge_dynamic_selection(&self, names: &[String]) -> Vec<String> {
        let mut merged = names.to_vec();
        for entry in &self.entries {
            if matches!(entry.source, ToolSource::Mcp | ToolSource::Plugin) {
                let name = entry.tool.definition().name;
                if !merged.contains(&name) {
                    merged.push(name);
                }
            }
        }
        merged
    }

    /// 按名查询是否动态 MCP 源（Mcp/Plugin；工具搜索直出豁免判定用）。
    pub fn is_dynamic_source(&self, name: &str) -> bool {
        self.get(name)
            .is_some_and(|e| matches!(e.source, ToolSource::Mcp | ToolSource::Plugin))
    }

    /// 全量注册面查询（G7 `all_tools` 面，对齐 pi `getAllTools`：插入序，
    /// 不受激活/门控约束）。
    pub fn tool_infos(&self) -> Vec<ToolInfo> {
        self.entries
            .iter()
            .map(|entry| {
                let definition = entry.tool.definition();
                ToolInfo {
                    name: definition.name,
                    description: definition.description,
                    input_schema: definition.input_schema,
                    snippet: entry.tool.prompt_snippet(),
                    source: entry.source,
                }
            })
            .collect()
    }

    /// 门控视图全集的 metadata 侧表（审批桥口径）：与 ToolSearch/
    /// ExecuteDeferredTool 语料的可达性一致——未激活工具经发现转发同轮即可
    /// 执行，审批必须按自身真实等级评估；仅登记激活集会让转发调用回退元
    /// 工具 wrapper 的 high 元数据，Auto 档全量弹卡（goal 长任务实证）。
    /// 门控与 [`ToolRegistry::resolve_active`] 同口径（allowed 白名单 /
    /// excluded 黑名单）；选集约束不适用——可达性不由激活集决定。
    pub(crate) fn metadata_for_registry(
        &self,
        allowed: Option<&HashSet<String>>,
        excluded: &HashSet<String>,
    ) -> HashMap<String, ToolMetadata> {
        self.entries
            .iter()
            .filter(|e| {
                let name = e.tool.definition().name;
                allowed.as_ref().is_none_or(|set| set.contains(&name)) && !excluded.contains(&name)
            })
            .map(|e| (e.tool.definition().name, e.metadata.clone()))
            .collect()
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
