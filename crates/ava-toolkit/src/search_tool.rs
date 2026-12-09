//! `ToolSearch` / `ExecuteDeferredTool` 内置工具 — 按需工具装配。
//!
//! 核心模型：
//! - **核心工具**（`core_tools` 名单内）始终直接下发，直接调用；
//! - **deferred 工具**（名单外）不直接下发，需先经 `ToolSearch`
//!   发现，再通过 `ExecuteDeferredTool` 代理执行。
//!
//! `ToolSearch` 支持：
//! - **关键词搜索**：按工具名/描述做 5 层评分排序；
//! - **选择性加载**：`select:tool1,tool2` 精确返回指定工具 schema；
//! - 自动排除核心工具（它们已直接可用）。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::{ToolMetadata, ToolRegistry};
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// 解析后的搜索查询（`+required` / optional 语义）。
#[derive(Debug, Default)]
struct ParsedSearchQuery {
    required: Vec<String>,
    optional: Vec<String>,
    all_terms: Vec<String>,
    normalized_query: String,
}

/// 工具搜索处理器缓存。
///
/// 封装 deferred 工具定义缓存与 BM25 风格 IDF 加权评分：
/// - 工具定义按源集合指纹缓存，命中时 `Arc` 复用，避免每次搜索全量构造；
/// - IDF 权重在搜索时基于当前定义集合计算，稀有词贡献更高。
#[derive(Default)]
struct ToolSearchHandlerCache {
    /// deferred 工具定义缓存：指纹 → 定义列表。
    defs: Arc<Mutex<HashMap<u64, Vec<ToolDefinition>>>>,
}

impl ToolSearchHandlerCache {
    fn new() -> Self {
        Self::default()
    }

    /// 按指纹获取或构建 deferred 工具定义缓存（源变化则指纹变化，自动重建）。
    fn deferred_defs(
        &self,
        fingerprint: u64,
        build: impl FnOnce() -> Vec<ToolDefinition>,
    ) -> Vec<ToolDefinition> {
        let mut cache = self.defs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cache.get(&fingerprint) {
            return cached.clone();
        }
        let defs = build();
        cache.insert(fingerprint, defs.clone());
        defs
    }

    /// 关键词搜索，返回按评分排序的工具定义。
    fn keyword_search(
        &self,
        parsed: &ParsedSearchQuery,
        defs: &[ToolDefinition],
        max_results: usize,
    ) -> Vec<(usize, ToolDefinition)> {
        // BM25 风格 IDF 权重：越稀有的词权重越高。
        let idf = Self::compute_idf(defs, &parsed.all_terms);
        let mut scored: Vec<(usize, ToolDefinition)> = defs
            .iter()
            .cloned()
            .filter_map(|def| {
                let score = Self::score_definition(&def, parsed, &idf);
                (score > 0).then_some((score, def))
            })
            .collect();
        scored.sort_by(|(a_score, a), (b_score, b)| {
            b_score
                .cmp(a_score)
                .then_with(|| a.name.cmp(&b.name))
        });
        scored.truncate(max_results);
        scored
    }

    /// 计算每个词的 IDF（逆文档频率），稀有词权重更高。
    fn compute_idf(defs: &[ToolDefinition], terms: &[String]) -> HashMap<String, f32> {
        let total = defs.len().max(1) as f32;
        let mut df: HashMap<String, usize> = HashMap::new();
        for def in defs {
            let name = def.name.to_lowercase();
            let desc = def.description.clone().unwrap_or_default().to_lowercase();
            let mut seen: Vec<String> = Vec::new();
            for term in terms {
                if (name.contains(term) || desc.contains(term)) && !seen.contains(term) {
                    seen.push(term.clone());
                    *df.entry(term.clone()).or_insert(0) += 1;
                }
            }
        }
        terms
            .iter()
            .map(|term| {
                let df = *df.get(term).unwrap_or(&0) as f32;
                // 平滑 IDF：避免 log(0)。
                let idf = ((total + 1.0) / (df + 1.0)).ln() + 1.0;
                (term.clone(), idf)
            })
            .collect()
    }

    /// 5 层评分 + BM25 风格 IDF 加权（层级匹配 + IDF 权重）。
    fn score_definition(
        def: &ToolDefinition,
        parsed: &ParsedSearchQuery,
        idf: &HashMap<String, f32>,
    ) -> usize {
        let name_lower = def.name.to_lowercase();
        let canonical_name = Self::canonical_tool_token(&def.name);
        let desc = def.description.clone().unwrap_or_default().to_lowercase();
        let canonical_desc = Self::canonical_tool_token(&desc);

        // 必需词过滤：任何必需词不匹配则排除。
        if parsed.required.iter().any(|term| {
            let canonical_term = Self::canonical_tool_token(term);
            !desc.contains(term) && !canonical_desc.contains(&canonical_term)
        }) {
            return 0;
        }

        let mut score = 0;
        for term in &parsed.all_terms {
            let canonical_term = Self::canonical_tool_token(term);
            if canonical_term.is_empty() {
                continue;
            }
            // IDF 权重：稀有词贡献更高（BM25 核心思想）。名称权重恒为 1.0，描述按 IDF 缩放。
            let idf_w = idf.get(term).copied().unwrap_or(1.0);
            // R4: 规范化名称完全匹配（+12）
            if canonical_name == canonical_term {
                score += 12;
            }
            // R2: 名称完全匹配（+8）
            if name_lower == *term {
                score += 8;
            }
            // R3: 名称包含关键词（+4）
            if name_lower.contains(term) {
                score += 4;
            }
            // R5: 规范化描述包含规范化关键词（+3 * IDF）
            if canonical_desc.contains(&canonical_term) {
                score += (3.0 * idf_w) as usize;
            }
            // R1: 原始描述包含关键词（+2 * IDF）
            if desc.contains(term) {
                score += (2.0 * idf_w) as usize;
            }
        }
        score
    }

    fn canonical_tool_token(value: &str) -> String {
        let mut canonical = value
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .flat_map(char::to_lowercase)
            .collect::<String>();
        if let Some(stripped) = canonical.strip_suffix("tool") {
            canonical = stripped.to_string();
        }
        canonical
    }
}

/// `ToolSearch`：按需发现 deferred 工具。
pub struct ToolSearch {
    registry: Arc<dyn ToolRegistry>,
    /// deferred 工具缓存与评分。
    cache: ToolSearchHandlerCache,
}

impl ToolSearch {
    pub fn new(registry: Arc<dyn ToolRegistry>) -> Self {
        Self {
            registry,
            cache: ToolSearchHandlerCache::new(),
        }
    }

    /// 计算 deferred 工具集合的指纹（基于工具名/描述，源变化则指纹变化）。
    fn fingerprint(&self, defs: &[ToolDefinition]) -> u64 {
        use std::hash::{Hash, Hasher};
        use std::collections::hash_map::DefaultHasher;
        let mut hasher = DefaultHasher::new();
        defs.len().hash(&mut hasher);
        for def in defs {
            def.name.hash(&mut hasher);
            def.description.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// 全部 deferred 工具定义（`schemas() − 核心名单`），带会话级缓存。
    ///
    /// 对齐设计 §3.5：语料取注册表全部 schema，核心名单过滤在此完成——
    /// `search_infos()` 语义已改为"全部工具"（供 `ToolSuggest` 全量评分），
    /// 不再承担 deferred 过滤。定义按源集合指纹缓存于 `ToolSearchHandlerCache`，
    /// 源变化才重建。
    fn deferred_tools(&self) -> Vec<ToolDefinition> {
        let defs = self.registry.schemas();
        let fp = self.fingerprint(&defs);
        self.cache.deferred_defs(fp, || {
            defs.into_iter()
                .filter(|d| !self.registry.is_direct(&d.name))
                .collect()
        })
    }

    /// 解析 `select:a,b,c` 语法。
    fn parse_select(query: &str) -> Option<Vec<String>> {
        query.trim().strip_prefix("select:").map(|rest| {
            rest.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
    }

    /// 关键词搜索，返回按评分排序的工具定义（委托给 `ToolSearchHandlerCache`）。
    async fn keyword_search(&self, query: &str, max_results: usize) -> Vec<(usize, ToolDefinition)> {
        let parsed = Self::parse_search_query(query);
        let deferred = self.deferred_tools();
        self.cache.keyword_search(&parsed, &deferred, max_results)
    }

    /// 格式化工具信息（可选完整 schema）。
    fn format_tool_info(def: &ToolDefinition, include_schema: bool) -> Value {
        let mut info = json!({
            "name": def.name,
            "description": def.description,
        });
        if include_schema {
            info["input_schema"] = def.input_schema.clone();
        }
        info
    }

    fn parse_search_query(query: &str) -> ParsedSearchQuery {
        let mut parsed = ParsedSearchQuery::default();
        for token in query
            .to_lowercase()
            .split(|ch: char| ch.is_whitespace() || ch == ',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            if let Some(rest) = token.strip_prefix('+') {
                Self::push_expanded_terms(&mut parsed.required, rest);
            } else {
                Self::push_expanded_terms(&mut parsed.optional, token);
            }
        }
        let mut all_terms = parsed.required.clone();
        for t in &parsed.optional {
            if !all_terms.contains(t) {
                all_terms.push(t.clone());
            }
        }
        parsed.all_terms = all_terms;
        parsed.normalized_query = parsed
            .all_terms
            .iter()
            .map(|t| Self::canonical_tool_token(t))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        parsed
    }

    fn push_expanded_terms(terms: &mut Vec<String>, token: &str) {
        for part in token
            .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .filter(|t| t.len() >= 2)
        {
            for expanded in Self::expand_token(part) {
                if !terms.contains(&expanded) {
                    terms.push(expanded);
                }
            }
        }
    }

    fn expand_token(token: &str) -> Vec<String> {
        let mut tokens = vec![token.to_string()];
        if token.len() > 4 {
            if let Some(stripped) = token.strip_suffix('s') {
                tokens.push(stripped.to_string());
            }
        }
        if token.len() > 5 {
            if let Some(stripped) = token.strip_suffix("ing") {
                tokens.push(stripped.to_string());
            }
            if let Some(stripped) = token.strip_suffix("ed") {
                tokens.push(stripped.to_string());
            }
        }
        tokens
    }

    fn canonical_tool_token(value: &str) -> String {
        let mut canonical = value
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .flat_map(char::to_lowercase)
            .collect::<String>();
        if let Some(stripped) = canonical.strip_suffix("tool") {
            canonical = stripped.to_string();
        }
        canonical
    }
}

impl AgentTool for ToolSearch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ToolSearch".into(),
            description: Some(
                "Search deferred tool definitions on demand. Use this tool before ExecuteDeferredTool.\n\n\
                 **When to use:**\n\
                 - Before using any tool not in your initial tool list\n\
                 - When you need complete parameter schemas for complex tools\n\
                 - When searching for tools by functionality (e.g., 'video generation', 'browser automation')\n\n\
                 **Query syntax:**\n\
                 - Keyword search: `\"browser automation\"` - searches by tool name and description\n\
                 - Selective lookup: `\"select:tool_name1,tool_name2\"` - returns full schemas for specific tools\n\n\
                 **IMPORTANT:** Core tools are ALWAYS available - call them directly. \
                 Discovered tools join your tool list on the next turn — call them directly once listed; \
                 to use one immediately this turn, fall back to ExecuteDeferredTool."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query. Use keyword search (e.g., 'video generation') or selective load syntax (e.g., 'select:tool1,tool2')."
                    },
                    "include_schema": {
                        "type": "boolean",
                        "description": "If true, include full JSON Schema for each matched deferred tool. Default: false.",
                        "default": false
                    },
                    "max_results": {
                        "type": "integer",
                        "description": "Maximum number of results to return. Default: 10, Max: 50.",
                        "default": 10
                    }
                },
                "required": ["query"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "meta".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            // 发现回注：本轮 found_tools 经 added_tool_names 交由引擎在工具批次
            // 落定后解析追加进模型工具数组（下一轮直调；同轮走 ExecuteDeferredTool
            // 兜底）。found_tools 与 added_tool_names 恒一致。
            let added = value["found_tools"]
                .as_array()
                .map(|names| {
                    names.iter().filter_map(Value::as_str).map(str::to_string).collect()
                })
                .unwrap_or_default();
            let mut result = finalize(value);
            result.added_tool_names = added;
            Ok(result)
        })
    }
}

impl ToolSearch {
    /// 执行体（错误保持 `String`，由 [`AgentTool::execute`] 统一映射）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let query = arguments["query"]
            .as_str()
            .ok_or("query parameter is required")?;
        let include_schema = arguments["include_schema"].as_bool().unwrap_or(false);
        let max_results = arguments["max_results"].as_u64().unwrap_or(10).min(50) as usize;

        // 选择性加载：select:a,b,c
        if let Some(names) = Self::parse_select(query) {
            if names.is_empty() {
                return Ok(json!({
                    "status": "error",
                    "message": "No tool names specified after 'select:'"
                }));
            }
            let mut found = Vec::new();
            let mut found_names = Vec::new();
            let mut not_found = Vec::new();
            for name in &names {
                if self.registry.is_direct(name) {
                    continue; // 已直接下发（核心/场景启用），跳过
                }
                if let Some(def) = self.registry.find_by_name(name) {
                    found_names.push(def.name.clone());
                    found.push(Self::format_tool_info(&def, include_schema));
                } else {
                    not_found.push(name.clone());
                }
            }
            let mut result = json!({
                "status": "success",
                "mode": "selective_load",
                "loaded_count": found.len(),
                // 稳定契约字段：execute 据此填充 added_tool_names，引擎在工具批次
                // 落定后回注模型工具数组（见本文件 ToolSearch::execute）。
                "found_tools": found_names,
                "tools": found,
                "usage_hint": "Discovered tools join your tool list on the next turn — call them directly once listed; to use one immediately this turn, fall back to ExecuteDeferredTool using {\"tool_name\":\"<name>\",\"params\":{...}}"
            });
            if !not_found.is_empty() {
                result["not_found"] = json!(not_found);
            }
            return Ok(result);
        }

        // 关键词搜索
        let matches = self.keyword_search(query, max_results).await;
        if matches.is_empty() {
            return Ok(json!({
                "status": "not_found",
                // 稳定契约字段：恒存在（空数组表示本轮无发现），供历史扫描器容错解析。
                "found_tools": [],
                "message": format!("No deferred tools found matching '{}'", query),
                "note": "Core tools are already available and are intentionally omitted from search results.",
                "tip": "Try broader keywords, or use select:tool_name if you know the tool name."
            }));
        }
        let tools: Vec<Value> = matches
            .iter()
            .map(|(_, def)| Self::format_tool_info(def, include_schema))
            .collect();
        Ok(json!({
            "status": "success",
            "mode": "keyword_search",
            "query": query,
            "total_matches": matches.len(),
            // 稳定契约字段：execute 据此填充 added_tool_names，引擎在工具批次
            // 落定后回注模型工具数组（见本文件 ToolSearch::execute）。
            "found_tools": matches.iter().map(|(_, def)| def.name.clone()).collect::<Vec<_>>(),
            "tools": tools,
            "usage_hint": if include_schema {
                "Discovered tools join your tool list on the next turn — call them directly once listed; to use one immediately this turn, fall back to ExecuteDeferredTool"
            } else {
                "Set include_schema=true to inspect full schemas. Discovered tools join your tool list on the next turn — call them directly once listed; to use one immediately this turn, fall back to ExecuteDeferredTool"
            }
        }))
    }
}

/// `ExecuteDeferredTool`：代理执行 deferred 工具。
pub struct ExecuteDeferredTool {
    registry: Arc<dyn ToolRegistry>,
}

impl ExecuteDeferredTool {
    pub fn new(registry: Arc<dyn ToolRegistry>) -> Self {
        Self { registry }
    }
}

impl AgentTool for ExecuteDeferredTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ExecuteDeferredTool".into(),
            description: Some(
                "Execute a deferred tool immediately. \
                 Discovered tools join your tool list on the next turn — call them directly once listed. \
                 Use this as the fallback to invoke a deferred tool in the current turn that is not yet in your tool list."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tool_name": {
                        "type": "string",
                        "description": "Name of the deferred tool to execute."
                    },
                    "params": {
                        "type": "object",
                        "description": "Arguments to pass to the target tool."
                    }
                },
                "required": ["tool_name", "params"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "meta".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

impl ExecuteDeferredTool {
    /// 执行体（错误保持 `String`，由 [`AgentTool::execute`] 统一映射）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let tool_name = arguments["tool_name"]
            .as_str()
            .ok_or("tool_name parameter is required")?
            .to_string();
        let params = arguments.get("params").cloned().unwrap_or_else(|| json!({}));

        // 已直接下发的工具（核心/场景启用）：提示直接调用。
        if self.registry.is_direct(&tool_name) {
            return Ok(json!({
                "status": "warning",
                "message": format!("{} is already available in your tool list. Call it directly instead of using ExecuteDeferredTool.", tool_name),
                "usage_hint": "Directly dispatched tools are already available in the model tool list."
            }));
        }

        let result = self.registry.execute(&tool_name, params).await.map_err(|e| {
            json!({
                "status": "error",
                "message": format!("Deferred tool '{}' failed: {}", tool_name, e),
                "error": e,
            })
            .to_string()
        })?;

        Ok(json!({
            "status": "success",
            "tool_name": tool_name,
            "result": result,
        }))
    }
}

#[cfg(test)]
#[path = "search_tool_tests.rs"]
mod tests;
