//! 工具搜索（发现式装配）：核心/延迟池划分、发现集共享态与注册表视图。
//!
//! 对齐 claude-code（`CORE_TOOLS` + 发现回注直调）与 pi（激活集动态语义、
//! resume 重放）：设计 `docs/ava-server/design/deferred-tool-loading-realignment-design.md`。
//!
//! - **发现集 = 历史的纯函数 + 会话内增量**：hydration 扫描历史 tool_result 的
//!   `added_tool_names` 并集播种（跨会话恢复稳定，pi #205 教训）；运行期
//!   `ToolSearch` 结果同字段经 harness `resolve_added_tools` 钩子同步（下一轮直调）。
//! - **直出豁免**：core 名单 ∪ 场景/显式选集 ∪ MCP/插件 MCP 源（`ToolSource::Mcp`
//!   /`Plugin` 恒直出，2026-10-08 决策）∪ 已发现集。
//! - [`ToolSearchMode::Off`] 为零改动逃生舱：不注册元工具、全量直出（等价历史行为）。

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use ava_harness::message::AgentMessage;
use ava_harness::tool::AgentTool;
use ava_harness::tools::{is_core_tool, ToolRegistry, ToolSearchInfo};
use ava_providers::types::ToolDefinition;
use ava_providers::ToolCall;
use tokio_util::sync::CancellationToken;

use super::registry::{ToolRegistry as AssemblyToolRegistry, ToolSource};

/// 工具搜索模式（发现式装配开关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolSearchMode {
    /// 延迟加载开启（默认，对齐 claude-code tst）：core/MCP 豁免直出，其余经
    /// `ToolSearch` 发现回注；注册 `ToolSearch`/`ExecuteDeferredTool` 元工具。
    #[default]
    Always,
    /// 自动（对齐 claude-code tst-auto）：延迟池定义 token 估算超过上下文窗口
    /// `percent`% 才延迟（同 [`ToolSearchMode::Always`]），否则全量直出
    /// （元工具照常下发，发现面为空）。P1 行为兼容：Always/Off 语义不变。
    Auto {
        /// 阈值百分比（claude-code 缺省 10）。
        percent: u8,
    },
    /// 关闭：全量直出、不注册元工具（等价历史行为，逃生舱）。
    Off,
    // P2 已落地 `Auto { percent }`（对齐 tst-auto）。
}

/// 发现集（会话级共享态）：`ToolSearch` 发现、后续请求直出的工具名集合。
///
/// 单一事实来源：hydration 播种（装配时）+ `resolve_added_tools` 钩子同步
/// （运行期）；[`super::tool_search::RegistryView::is_direct`] 与激活选集展开
/// 共同消费。
#[derive(Default)]
pub struct DiscoveredTools(Mutex<BTreeSet<String>>);

impl DiscoveredTools {
    pub fn new() -> Self {
        Self::default()
    }

    /// 批量登记（hydration 播种 / 回注钩子同步；空集短路）。
    pub fn insert_all(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(names.iter().cloned());
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(name)
    }

    /// 已发现工具名（BTreeSet 序，稳定可断言）。
    pub fn names(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

/// hydration 播种：历史中所有 tool_result 携带的 `added_tool_names` 并集
/// （BTreeSet 去重稳定序）。字段缺失（旧会话/异构数据）= 空贡献，安全退化。
pub fn collect_discovered_from_history(messages: &[AgentMessage]) -> Vec<String> {
    let mut names = BTreeSet::new();
    for message in messages {
        if let AgentMessage::ToolResult(t) = message {
            names.extend(t.added_tool_names.iter().cloned());
        }
    }
    names.into_iter().collect()
}

/// 直出名集展开（装配点一次计算）：显式选集 ∪ core∩注册 ∪ MCP/插件 MCP 源
/// 豁免 ∪ 已发现。产出一个供 `resolve_active` 的选集与 [`RegistryView`] 的
/// 直出豁免基集共用（core 名单由 [`RegistryView::is_direct`] 另行判定）。
pub fn expand_direct_selection(
    registry: &AssemblyToolRegistry,
    explicit: Option<&[String]>,
    discovered: &DiscoveredTools,
) -> Vec<String> {
    let mut names = explicit.unwrap_or_default().to_vec();
    for name in registry.names() {
        if (is_core_tool(&name) || registry.is_dynamic_source(&name)) && !names.contains(&name) {
            names.push(name);
        }
    }
    // 发现集显式并入：发现名可能暂不在本次注册表（如 MCP 源重建间隙），
    // resolve_active 对未知名忽略，并入无副作用。
    for name in discovered.names() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// server 注册表的 [`ava_harness::tools::ToolRegistry`] 视图：`ToolSearch` /
/// `ExecuteDeferredTool` 的语料与执行面。
///
/// - 语料 = 装配时注册表快照（白/黑名单门控后）；`is_direct` = core 名单 ∪
///   直出豁免基集（显式选集 + MCP 源）∪ 发现集（动态，随回注增长）；
/// - 执行：门控检查后委托目标工具（防 disallowed 经代理绕过）；取消/进度不
///   贯穿内层（与 toolkit `Registry::execute` 同口径）。
pub struct RegistryView {
    tools: Vec<Arc<dyn AgentTool>>,
    /// 直出豁免基集：显式选集 + MCP/插件 MCP 源 + 已发现（core 名单另行判定）。
    direct_extra: HashSet<String>,
    discovered: Arc<DiscoveredTools>,
    allowed: Option<HashSet<String>>,
    excluded: HashSet<String>,
}

impl RegistryView {
    pub fn new(
        tools: Vec<Arc<dyn AgentTool>>,
        direct_extra: Vec<String>,
        discovered: Arc<DiscoveredTools>,
        allowed: Option<HashSet<String>>,
        excluded: HashSet<String>,
    ) -> Self {
        Self {
            tools,
            direct_extra: direct_extra.into_iter().collect(),
            discovered,
            allowed,
            excluded,
        }
    }

    /// 门控：白名单（`None` = 不限）∩ 黑名单剔除。
    fn gated(&self, name: &str) -> bool {
        self.allowed.as_ref().is_none_or(|set| set.contains(name)) && !self.excluded.contains(name)
    }

    fn find(&self, name: &str) -> Option<&Arc<dyn AgentTool>> {
        self.tools.iter().find(|t| t.definition().name == name)
    }
}

#[async_trait]
impl ToolRegistry for RegistryView {
    fn schemas(&self) -> Vec<ToolDefinition> {
        self.tools
            .iter()
            .map(|t| t.definition())
            .filter(|d| self.gated(&d.name))
            .collect()
    }

    fn find_by_name(&self, name: &str) -> Option<ToolDefinition> {
        self.gated(name)
            .then(|| self.find(name))
            .flatten()
            .map(|t| t.definition())
    }

    fn metadata(&self, name: &str) -> Option<ava_harness::tools::ToolMetadata> {
        self.gated(name)
            .then(|| self.find(name))
            .flatten()
            .map(|t| t.metadata())
    }

    fn search_infos(&self) -> Vec<ToolSearchInfo> {
        self.tools
            .iter()
            .filter(|t| self.gated(&t.definition().name))
            .map(|t| {
                let definition = t.definition();
                let mut search_text = format!(
                    "{} {}",
                    definition.name,
                    definition.description.clone().unwrap_or_default()
                );
                if let Some(snippet) = t.prompt_snippet() {
                    search_text.push(' ');
                    search_text.push_str(&snippet);
                }
                ToolSearchInfo {
                    name: definition.name.clone(),
                    search_text,
                    definition,
                }
            })
            .collect()
    }

    /// 直出判定（动态）：core 名单 ∪ 豁免基集 ∪ 发现集——发现集随回注增长，
    /// `ToolSearch` 语料随之收窄（重复发现返回空集，模型转直调）。
    fn is_direct(&self, name: &str) -> bool {
        is_core_tool(name) || self.direct_extra.contains(name) || self.discovered.contains(name)
    }

    async fn execute(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if !self.gated(name) {
            return Err(format!("工具 {name} 不在当前会话允许面（白/黑名单门控）"));
        }
        let tool = self
            .find(name)
            .ok_or_else(|| format!("工具 {name} 未注册"))?
            .clone();
        let call = ToolCall {
            id: "registry_view".into(),
            name: tool.definition().name,
            arguments,
        };
        let result = tool
            .execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
            .await
            .map_err(|f| f.message)?;
        Ok(result.details)
    }
}

/// 下发排序稳定（设计 §3.1/§4 P1c，claude-code §3.7 同款）：core 工具保持
/// 注册序为连续前缀，其余按名排序（确定性，prompt-cache 友好）。仅在
/// [`ToolSearchMode::Always`] 的 `active` 组装点应用；`Off` 保持注册序
/// （与历史行为逐字节等价的回归承诺）。回注追加（`resolve_added_tools`）
/// 恒在后缀，前缀不受影响。
pub(crate) fn sort_direct_prefix(active: Vec<Arc<dyn AgentTool>>) -> Vec<Arc<dyn AgentTool>> {
    let (core, rest): (Vec<_>, Vec<_>) = active
        .into_iter()
        .partition(|t| is_core_tool(&t.definition().name));
    let mut rest = rest;
    rest.sort_by(|a, b| a.definition().name.cmp(&b.definition().name));
    core.into_iter().chain(rest).collect()
}

/// 延迟池定义 token 估算（设计 §4 P2，对齐 claude-code tst-auto）：注册全集
/// 减直出豁免（core ∪ MCP/插件源 ∪ 显式选集 ∪ 已发现）后，逐工具定义字符数
/// / 2.5 ≈ token 求和。
pub(crate) fn deferred_pool_tokens(
    registry: &AssemblyToolRegistry,
    explicit: Option<&[String]>,
    discovered: &DiscoveredTools,
) -> usize {
    let mut chars = 0usize;
    for tool in registry.snapshot() {
        let definition = tool.definition();
        let name = &definition.name;
        if is_core_tool(name)
            || registry.is_dynamic_source(name)
            || explicit.is_some_and(|names| names.iter().any(|n| n == name))
            || discovered.contains(name)
        {
            continue;
        }
        let schema = serde_json::to_string(&definition.input_schema).unwrap_or_default();
        chars += name.len()
            + definition.description.as_deref().map(str::len).unwrap_or(0)
            + schema.len();
    }
    chars * 2 / 5 // 字符数 / 2.5 ≈ token（整型化：×2/5）
}

/// 元工具注册名（装配点注册 + 选集扩展共用；测试断言其均在 core 名单内）。
pub const META_TOOL_NAMES: [&str; 2] = ["ToolSearch", "ExecuteDeferredTool"];

/// 装配点辅助：按模式产出激活选集并按需注册元工具。
///
/// 返回 `(选集, 延迟池生效)`：后者供提示词分节判定（设计 §3.2
/// `deferred_active = mode != Off && ToolSearch 已下发 && 延迟池非空`）。
///
/// - `Off`：保持现状语义（显式选集透传，`None` = 注册表全集受门控）；
/// - `Always`：展开直出名集（core ∪ MCP 豁免 ∪ 显式选集 ∪ 已发现）+ 注册
///   `ToolSearch`/`ExecuteDeferredTool`（`ToolSource::Meta`）；
/// - `Auto { percent }`：延迟池 token 估算 ≤ `context_window × percent%`
///   时全量直出（选集 = 注册全集 + 元工具，发现面为空）；超阈值同 `Always`。
pub(crate) fn apply_tool_search_mode(
    registry: &mut AssemblyToolRegistry,
    mode: ToolSearchMode,
    explicit: Option<Vec<String>>,
    discovered: &Arc<DiscoveredTools>,
    allowed: Option<&HashSet<String>>,
    excluded: &HashSet<String>,
    context_window: u32,
) -> (Option<Vec<String>>, bool) {
    match mode {
        ToolSearchMode::Off => (explicit, false),
        ToolSearchMode::Always => {
            let selection =
                register_meta_with_expansion(registry, explicit, discovered, allowed, excluded);
            (Some(selection), true)
        }
        ToolSearchMode::Auto { percent } => {
            let threshold = (context_window as usize).saturating_mul(percent as usize) / 100;
            let pool = deferred_pool_tokens(registry, explicit.as_deref(), discovered);
            if pool <= threshold {
                // 低于阈值：全量直出（元工具照常下发，发现面为空）。
                let mut selection: Vec<String> = registry.names().into_iter().collect();
                selection.extend(META_TOOL_NAMES.iter().map(|n| (*n).to_string()));
                register_meta_tools(registry, discovered, allowed, excluded);
                (Some(selection), false)
            } else {
                let selection =
                    register_meta_with_expansion(registry, explicit, discovered, allowed, excluded);
                (Some(selection), true)
            }
        }
    }
}

/// 注册 ToolSearch/ExecuteDeferredTool 元工具（语料 = 门控后的注册表视图）。
fn register_meta_tools(
    registry: &mut AssemblyToolRegistry,
    discovered: &Arc<DiscoveredTools>,
    allowed: Option<&HashSet<String>>,
    excluded: &HashSet<String>,
) {
    let base = registry.snapshot();
    let view = Arc::new(RegistryView::new(
        base,
        Vec::new(),
        Arc::clone(discovered),
        allowed.cloned(),
        excluded.clone(),
    ));
    let corpus: Arc<dyn ToolRegistry> = view;
    registry.register(
        Arc::new(ava_toolkit::search_tool::ToolSearch::new(Arc::clone(
            &corpus,
        ))),
        ToolSource::Meta,
    );
    registry.register(
        Arc::new(ava_toolkit::search_tool::ExecuteDeferredTool::new(corpus)),
        ToolSource::Meta,
    );
}

/// Always/Auto-超阈值共用路径：展开直出名集并注册元工具。
fn register_meta_with_expansion(
    registry: &mut AssemblyToolRegistry,
    explicit: Option<Vec<String>>,
    discovered: &Arc<DiscoveredTools>,
    allowed: Option<&HashSet<String>>,
    excluded: &HashSet<String>,
) -> Vec<String> {
    let base = expand_direct_selection(registry, explicit.as_deref(), discovered);
    // 直出豁免基集供 RegistryView 判定（core 名单由 is_direct 另行判定）。
    let view = Arc::new(RegistryView::new(
        registry.snapshot(),
        base.clone(),
        Arc::clone(discovered),
        allowed.cloned(),
        excluded.clone(),
    ));
    let corpus: Arc<dyn ToolRegistry> = view;
    registry.register(
        Arc::new(ava_toolkit::search_tool::ToolSearch::new(Arc::clone(
            &corpus,
        ))),
        ToolSource::Meta,
    );
    registry.register(
        Arc::new(ava_toolkit::search_tool::ExecuteDeferredTool::new(corpus)),
        ToolSource::Meta,
    );
    let mut selection = base;
    selection.extend(META_TOOL_NAMES.iter().map(|n| (*n).to_string()));
    selection
}

#[cfg(test)]
#[path = "tool_search_tests.rs"]
mod tests;
