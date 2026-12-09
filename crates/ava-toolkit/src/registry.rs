//! 具体 `ToolRegistry` 实现 — 包装一组原生 [`AgentTool`](ava_harness::tool::AgentTool)。
//!
//! `ava-tools` 只定义 `ToolRegistry` trait；本模块提供可注入引擎的具体注册表，
//! 实现 `schemas` / `metadata` / `execute` 委托。内部直接持有原生工具；
//! `execute`（legacy 口径）经 no-op 取消/进度回调委托 `AgentTool::execute`
//! 取 `details`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use ava_harness::tool::AgentTool;
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::{ToolMetadata, ToolRegistry, ToolSearchInfo};

/// 基于 `HashMap<String, Arc<dyn AgentTool>>` 的注册表（O(1) 名称查找）。
pub struct Registry {
    /// 名称 → 工具（去重，Arc 廉价共享）。
    by_name: HashMap<String, Arc<dyn AgentTool>>,
    /// 保持插入顺序的工具名（供 `schemas()` 稳定输出）。
    order: Vec<String>,
    /// 场景启用集：群聊 / 智能体团队等场景专属工具名，仅在本注册表实例内
    /// 直接下发（不在全局核心名单，见 [`Registry::with_scenario_tools`]）。
    scenario_core: HashSet<String>,
}

impl Registry {
    pub fn new(tools: Vec<Arc<dyn AgentTool>>) -> Self {
        let mut by_name = HashMap::new();
        let mut order = Vec::new();
        for tool in tools {
            let def = tool.definition();
            let name = def.name.clone();
            if by_name.contains_key(&name) {
                continue; // 重名去重，保留先注册者。
            }
            by_name.insert(name.clone(), tool);
            order.push(name);
        }
        Self { by_name, order, scenario_core: HashSet::new() }
    }

    /// 启用场景工具（仅在本注册表实例内直接下发）。
    ///
    /// 群聊 / 智能体团队等场景专属工具不在全局核心名单（`core_tools`），
    /// 由装配方在对应场景的注册表实例上显式启用——"场景即名单"：注册即可见，
    /// 非对应场景不可见。
    pub fn with_scenario_tools<S>(mut self, names: impl IntoIterator<Item = S>) -> Self
    where
        S: AsRef<str>,
    {
        self.scenario_core
            .extend(names.into_iter().map(|s| s.as_ref().to_string()));
        self
    }

    /// 当前工具数。
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

#[async_trait]
impl ToolRegistry for Registry {
    fn schemas(&self) -> Vec<ToolDefinition> {
        self.order
            .iter()
            .filter_map(|name| self.by_name.get(name))
            .map(|t| t.definition())
            .collect()
    }

    fn find_by_name(&self, name: &str) -> Option<ToolDefinition> {
        self.by_name.get(name).map(|t| t.definition())
    }

    fn metadata(&self, name: &str) -> Option<ToolMetadata> {
        self.by_name.get(name).map(|t| t.metadata())
    }

    fn search_infos(&self) -> Vec<ToolSearchInfo> {
        self.order
            .iter()
            .filter_map(|name| self.by_name.get(name))
            // 遍历全部工具（对齐设计 §3.6）：核心 / deferred 一并返回，
            // deferred 过滤职责上移到 `ToolSearch`（名单判定）；`ToolSuggest`
            // 依赖全量语料对核心工具也给出建议。
            .map(|t| {
                let def = t.definition();
                let meta = t.metadata();
                let search_text = format!(
                    "{} {} {}",
                    def.name,
                    def.description.clone().unwrap_or_default(),
                    meta.category
                );
                ToolSearchInfo { name: def.name.clone(), search_text, definition: def }
            })
            .collect()
    }

    fn is_direct(&self, name: &str) -> bool {
        // 全局核心名单 ∪ 场景启用集（"场景即名单"，见 `with_scenario_tools`）。
        self.scenario_core.contains(name) || crate::core_tools::is_core_tool(name)
    }

    #[tracing::instrument(
        name = "execute_tool",
        skip_all,
        fields(
            gen_ai.tool.name = %name,
            gen_ai.operation.name = "execute_tool",
            gen_ai.system = "openai",
            ava.tool.call = tracing::field::Empty,
            ava.tool.result = tracing::field::Empty,
        ),
    )]
    async fn execute(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let started = std::time::Instant::now();
        // 调用记录（工具名 + 参数摘要，前 300 字符）：trace 直接可读调用了什么工具与入参。
        // 执行前即 record：未知工具（提前返回）或执行报错的路径也不丢调用记录。
        let call = summarize_json(&serde_json::json!({ "tool": name, "args": arguments }), 300);
        tracing::Span::current().record("ava.tool.call", call.as_str());
        let result = {
            let tool = self
                .by_name
                .get(name)
                .ok_or_else(|| format!("unknown tool: {name}"))?;
            let call =
                ToolCall { id: "registry".into(), name: name.to_string(), arguments };
            tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
                .await
                .map(|r| r.details)
                .map_err(|f| f.message)
        };
        let error = result.is_err();
        ava_telemetry::metrics::record_tool_call(name, error);
        if let Ok(v) = &result {
            // 结果摘要（前 500 字符）：工具产出的事件内容进入 trace。
            tracing::Span::current().record("ava.tool.result", summarize_json(v, 500).as_str());
        }
        if error {
            tracing::Span::current().record("error.type", "tool_error");
            ava_telemetry::metrics::record_error("tool");
            tracing::warn!(duration_ms = started.elapsed().as_millis(), "tool failed");
        } else {
            tracing::debug!(duration_ms = started.elapsed().as_millis(), "tool ok");
        }
        result
    }
}

/// JSON 值摘要：紧凑序列化后截断（`chars().take(n)`，避免多字节 panic）。
fn summarize_json(v: &Value, max: usize) -> String {
    let s = v.to_string();
    s.chars().take(max).collect()
}
