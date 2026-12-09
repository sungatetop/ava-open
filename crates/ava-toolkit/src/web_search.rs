//! API 型搜索工具：bing / brave / tavily / searxng / duckduckgo。
//!
//! 采用 Ava 工具范式。这些工具是**平行的独立工具**，
//! 无论桌面端还是 Web 端均可使用（纯 HTTP，不依赖 WebView / tauri）。密钥走
//! `SecretStore`（`<data_dir>/secrets.json`，key=`search:{engine}`），可经环境变量兜底。
//!
//! 权限：只读网络探索，低风险免审批（`ToolMetadata::low("network")`，与 plan 模式
//! 只读白名单语义一致）。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查（HTTP 客户端
//! 自带超时），执行体收口为 `run_*` 自由函数（错误保持 `String`，统一
//! `map_err(ToolFailure::message)`）。

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use scraper::{Html, Selector};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::finalize;
use crate::search_parser::SearchItem;

/// 搜索工具统一输出结构。
fn search_result(query: &str, engine: &str, results: Vec<SearchItem>) -> Value {
    let formatted: Vec<Value> = results.iter().map(|r| json!(r)).collect();
    json!({
        "query": query,
        "engine": engine,
        "count": formatted.len(),
        "results": formatted
    })
}

/// 从参数中取 `query` 字符串。
fn query_arg(args: &Value) -> Result<String, String> {
    args.get("query")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "search: missing query".to_string())
}

/// 构造预配置的搜索 HTTP 客户端（伪装 Chrome UA + 20s 超时）。
pub fn create_search_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// 从环境变量读取 key（兜底）。
fn env_key(names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| std::env::var(n).ok())
}

/// Bing 官方搜索 API。
pub struct BingSearchTool {
    client: reqwest::Client,
    api_key: Option<String>,
}

impl BingSearchTool {
    pub fn new(api_key: Option<String>) -> Self {
        Self { client: create_search_client(), api_key }
    }
}

impl AgentTool for BingSearchTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "BingSearch".into(),
            description: Some(
                "Search the web using Bing. Use this to find real-time information or specific details from the internet. It is recommended to use English for queries. Read-only network access.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The search query" }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_bing_search(&client, api_key, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// BingSearch 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_bing_search(
    client: &reqwest::Client,
    api_key: Option<String>,
    args: Value,
) -> Result<Value, String> {
    let query = query_arg(&args)?;
    let api_key = api_key
        .or_else(|| env_key(&["BING_SEARCH_API_KEY"]))
        .ok_or("BingSearch: missing API key. Configure it in settings.")?;

    let response = client
        .get("https://api.bing.microsoft.com/v7.0/search")
        .header("Ocp-Apim-Subscription-Key", &api_key)
        .query(&[("q", query.as_str()), ("count", "8")])
        .send()
        .await
        .map_err(|e| format!("BingSearch: network error: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("BingSearch: API failed with status: {}", response.status()));
    }

    let data: Value = response
        .json()
        .await
        .map_err(|e| format!("BingSearch: failed to parse response: {e}"))?;

    let mut results = Vec::new();
    if let Some(values) = data["webPages"]["value"].as_array() {
        for item in values {
            results.push(SearchItem {
                title: item["name"].as_str().unwrap_or_default().to_string(),
                snippet: item["snippet"].as_str().unwrap_or_default().to_string(),
                link: item["url"].as_str().unwrap_or_default().to_string(),
            });
        }
    }
    Ok(search_result(&query, "bing", results))
}

/// Brave 官方搜索 API。
pub struct BraveSearchTool {
    client: reqwest::Client,
    api_key: Option<String>,
}

impl BraveSearchTool {
    pub fn new(api_key: Option<String>) -> Self {
        Self { client: create_search_client(), api_key }
    }
}

impl AgentTool for BraveSearchTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "BraveSearch".into(),
            description: Some(
                "Search the web using Brave Search. Privacy-focused and high-quality results. Read-only network access.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The search query" }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_brave_search(&client, api_key, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// BraveSearch 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_brave_search(
    client: &reqwest::Client,
    api_key: Option<String>,
    args: Value,
) -> Result<Value, String> {
    let query = query_arg(&args)?;
    let api_key = api_key
        .or_else(|| env_key(&["BRAVE_SEARCH_API_KEY"]))
        .ok_or("BraveSearch: missing API key. Configure it in settings.")?;

    let response = client
        .get("https://api.search.brave.com/res/v1/web/search")
        .header("X-Subscription-Token", &api_key)
        .query(&[("q", query.as_str())])
        .send()
        .await
        .map_err(|e| format!("BraveSearch: network error: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("BraveSearch: API failed with status: {}", response.status()));
    }

    let data: Value = response
        .json()
        .await
        .map_err(|e| format!("BraveSearch: failed to parse response: {e}"))?;

    let mut results = Vec::new();
    if let Some(web_results) = data["web"]["results"].as_array() {
        for item in web_results {
            results.push(SearchItem {
                title: item["title"].as_str().unwrap_or_default().to_string(),
                snippet: item["description"].as_str().unwrap_or_default().to_string(),
                link: item["url"].as_str().unwrap_or_default().to_string(),
            });
        }
    }
    Ok(search_result(&query, "brave", results))
}

/// Tavily 搜索 API（专为 LLM 优化）。
pub struct TavilySearchTool {
    client: reqwest::Client,
    api_key: Option<String>,
}

impl TavilySearchTool {
    pub fn new(api_key: Option<String>) -> Self {
        Self { client: create_search_client(), api_key }
    }
}

impl AgentTool for TavilySearchTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "TavilySearch".into(),
            description: Some(
                "Search the web using Tavily AI. Optimized for LLM agents with clean, high-quality results. Read-only network access.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The search query" }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_tavily_search(&client, api_key, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// TavilySearch 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_tavily_search(
    client: &reqwest::Client,
    api_key: Option<String>,
    args: Value,
) -> Result<Value, String> {
    let query = query_arg(&args)?;
    let api_key = api_key
        .or_else(|| env_key(&["TAVILY_API_KEY"]))
        .ok_or("TavilySearch: missing API key. Configure it in settings.")?;

    let response = client
        .post("https://api.tavily.com/search")
        .json(&json!({
            "api_key": api_key,
            "query": query,
            "search_depth": "advanced",
            "max_results": 5
        }))
        .send()
        .await
        .map_err(|e| format!("TavilySearch: network error: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("TavilySearch: API failed with status: {}", response.status()));
    }

    let data: Value = response
        .json()
        .await
        .map_err(|e| format!("TavilySearch: failed to parse response: {e}"))?;

    let mut results = Vec::new();
    if let Some(tavily_results) = data["results"].as_array() {
        for item in tavily_results {
            results.push(SearchItem {
                title: item["title"].as_str().unwrap_or_default().to_string(),
                snippet: item["content"].as_str().unwrap_or_default().to_string(),
                link: item["url"].as_str().unwrap_or_default().to_string(),
            });
        }
    }
    Ok(search_result(&query, "tavily", results))
}

/// SearXNG 元搜索。
pub struct SearXNGSearchTool {
    client: reqwest::Client,
    instance_url: Option<String>,
}

impl SearXNGSearchTool {
    pub fn new(instance_url: Option<String>) -> Self {
        Self { client: create_search_client(), instance_url }
    }
}

impl AgentTool for SearXNGSearchTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "SearxngSearch".into(),
            description: Some(
                "Search the web using a SearXNG instance. Meta-search engine combining results from multiple sources. Read-only network access.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The search query" }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let instance_url = self.instance_url.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_searxng_search(&client, instance_url, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// SearxngSearch 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_searxng_search(
    client: &reqwest::Client,
    instance_url: Option<String>,
    args: Value,
) -> Result<Value, String> {
    let query = query_arg(&args)?;
    let base_url = instance_url.unwrap_or_else(|| "https://searx.be".to_string());
    let url = if base_url.ends_with("/search") {
        base_url
    } else {
        format!("{}/search", base_url.trim_end_matches('/'))
    };

    let response = client
        .get(&url)
        .query(&[("q", query.as_str()), ("format", "json"), ("categories", "general")])
        .send()
        .await
        .map_err(|e| format!("SearxngSearch: network error: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("SearxngSearch: API failed with status: {}", response.status()));
    }

    let data: Value = response
        .json()
        .await
        .map_err(|e| format!("SearxngSearch: failed to parse response: {e}"))?;

    let mut results = Vec::new();
    if let Some(searx_results) = data["results"].as_array() {
        for item in searx_results {
            results.push(SearchItem {
                title: item["title"].as_str().unwrap_or_default().to_string(),
                snippet: item["content"].as_str().unwrap_or_default().to_string(),
                link: item["url"].as_str().unwrap_or_default().to_string(),
            });
        }
    }
    Ok(search_result(&query, "searxng", results))
}

/// DuckDuckGo 搜索（直接 HTTP + HTML 解析，无 key，跨模式兜底）。
pub struct DuckDuckGoSearchTool {
    client: reqwest::Client,
}

/// DuckDuckGo 可达性探测缓存（进程级，10 分钟 TTL）：避免每次会话装配重复探测。
static DUCKDUCKGO_PROBE: std::sync::Mutex<Option<(std::time::Instant, bool)>> =
    std::sync::Mutex::new(None);

impl DuckDuckGoSearchTool {
    pub fn new() -> Self {
        Self { client: create_search_client() }
    }

    /// 探测 DuckDuckGo HTML 端点可达性，用于注册门控。
    ///
    /// 免密钥工具无法像 bing/tavily 那样以「是否配置密钥」作为注册门控，因此在
    /// 会话装配时做一次轻量 HTTP 探测（3s 超时、要求 2xx）：不可达则不注册，
    /// 避免向模型暴露必然失败的无效工具。结果缓存 10 分钟，网络恢复后在下次
    /// 会话装配时自动重新注册。
    pub async fn probe_reachable() -> bool {
        const TTL: std::time::Duration = std::time::Duration::from_secs(600);
        if let Ok(cached) = DUCKDUCKGO_PROBE.lock() {
            if let Some((at, ok)) = *cached {
                if at.elapsed() < TTL {
                    return ok;
                }
            }
        }
        let ok = probe_once().await;
        if let Ok(mut cached) = DUCKDUCKGO_PROBE.lock() {
            *cached = Some((std::time::Instant::now(), ok));
        }
        ok
    }
}

impl Default for DuckDuckGoSearchTool {
    fn default() -> Self {
        Self::new()
    }
}

/// 单次探测：GET HTML 端点，3s 超时内返回 2xx 视为可达。
async fn probe_once() -> bool {
    let fut = async {
        create_search_client()
            .get("https://html.duckduckgo.com/html/?q=probe")
            .send()
            .await
            .ok()
            .is_some_and(|r| r.status().is_success())
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), fut)
        .await
        .unwrap_or(false)
}

/// 抓取 DuckDuckGo HTML 结果并解析（错误保持 `String`，由 execute 统一映射）。
async fn search(client: &reqwest::Client, query: &str, max_results: usize) -> Result<Vec<SearchItem>, String> {
    let url = format!(
        "https://html.duckduckgo.com/html/?q={}",
        urlencoding::encode(query)
    );
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("DuckDuckGoSearch: request failed: {e}"))?;
    let html_content = response
        .text()
        .await
        .map_err(|e| format!("DuckDuckGoSearch: failed to read response: {e}"))?;
    parse_duckduckgo(&html_content, max_results)
}

impl AgentTool for DuckDuckGoSearchTool {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "DuckDuckGoSearch".into(),
            description: Some(
                "Search the web using DuckDuckGo. Use this for privacy-focused searches or finding information. Read-only network access.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The search query" }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_duckduckgo_search(&client, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// DuckDuckGoSearch 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_duckduckgo_search(client: &reqwest::Client, args: Value) -> Result<Value, String> {
    let query = query_arg(&args)?;
    let results = search(client, &query, 8).await?;
    Ok(search_result(&query, "duckduckgo", results))
}

/// 解析 DuckDuckGo HTML 搜索结果。
fn parse_duckduckgo(html: &str, max_results: usize) -> Result<Vec<SearchItem>, String> {
    let document = Html::parse_document(html);
    let result_selectors = ["table.result-stable", ".result", "tr"];

    for selector_str in result_selectors {
        let result_selector = Selector::parse(selector_str).map_err(|e| e.to_string())?;
        let items: Vec<_> = document.select(&result_selector).collect();
        if items.is_empty() {
            continue;
        }

        let title_selector = Selector::parse("a.result-link, .result__a").map_err(|e| e.to_string())?;
        let snippet_selector =
            Selector::parse(".result-snippet, .result__snippet").map_err(|e| e.to_string())?;

        let mut results = Vec::new();
        for result in items.into_iter().take(max_results) {
            if let Some(title_node) = result.select(&title_selector).next() {
                let title = title_node
                    .text()
                    .collect::<Vec<_>>()
                    .join("")
                    .trim()
                    .to_string();
                let link = title_node.value().attr("href").unwrap_or_default();

                let final_link = if link.starts_with("//") {
                    format!("https:{link}")
                } else if link.starts_with('/') {
                    format!("https://duckduckgo.com{link}")
                } else {
                    link.to_string()
                };

                let snippet = result
                    .select(&snippet_selector)
                    .map(|n| n.text().collect::<Vec<_>>().join(""))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_string();

                if !title.is_empty() && final_link.starts_with("http") {
                    results.push(SearchItem { title, snippet, link: final_link });
                }
            }
        }
        if !results.is_empty() {
            return Ok(results);
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
#[path = "web_search_tests.rs"]
mod tests;
