//! `WebSearch` 工具：基于独立隐藏 webview 的真实环境搜索（原生 [`AgentTool`]）。
//!
//! 复用 `BrowserCommandRouter`：每次查询生成**独立一次性隐藏页面**（tab_id 前缀
//! `websearch-`）并下发 `Goto`（导航到搜索 URL）与 `Content`（取整页
//! `document.documentElement.outerHTML`），再用 `ava_toolkit::SearchParser` 解析搜索
//! 结果；搜索结束后由后台任务尽力关闭该页面（不阻塞结果回传）。前端将 `websearch-`
//! 前缀命令路由到离屏隐藏的 webview（不进 tab 栏与 Canvas），并行 WebSearch 调用
//! 各自拥有独立 webview、导航互不覆盖，用后即毁。
//!
//! 浏览器模式（前端未连接 / 无活跃会话）时 `BrowserCommandRouter::dispatch` 返回
//! "浏览器不可用"，`web_search` 自动不可用，并提示改用 API 型搜索工具。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use ava_toolkit::{build_search_url, parse_engine, SearchParser};

use crate::browser_cmd::{BrowserCommand, BrowserResult};
use crate::browser_router::BrowserCommandRouter;

/// 一次性搜索页 tab id 前缀（前端按此前缀路由到独立隐藏 webview，与 `builtin_browser_*`
/// 的常驻 `default` 标签页隔离，不进 tab 栏与 Canvas）。
const SEARCH_TAB_PREFIX: &str = "websearch-";

/// 每次查询生成独立一次性页面 id（`websearch-<uuid>`）：并行 WebSearch 各用
/// 各的隐藏 webview，`Goto` 导航互不覆盖。
fn new_search_tab_id() -> String {
    format!("{SEARCH_TAB_PREFIX}{}", uuid::Uuid::new_v4().simple())
}

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// `WebSearch` 工具（绑定 BrowserCommandRouter）。
pub struct WebSearchTool {
    router: Arc<BrowserCommandRouter>,
    /// 座位槽：诊断 HTML 落盘按当前登录分区解析（未绑定回退公共根），
    /// 不读进程级当前用户。
    seat: Arc<crate::seat::SeatSlot>,
    /// 数据根目录（与 `seat` 协作派生分区 logs 目录）。
    data_dir: PathBuf,
}

impl WebSearchTool {
    pub fn new(
        router: Arc<BrowserCommandRouter>,
        seat: Arc<crate::seat::SeatSlot>,
        data_dir: PathBuf,
    ) -> Self {
        Self {
            router,
            seat,
            data_dir,
        }
    }
}

impl AgentTool for WebSearchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "WebSearch".into(),
            description: Some(
                "Search the web using a hidden built-in browser webview (each query runs in its own isolated, invisible webview that is destroyed afterwards; nothing is shown in the app UI) and return structured results. \
                 Real browser rendering makes it resilient to anti-bot measures; results are parsed into title/snippet/link items. \
                 Engines: bing / baidu / google / duckduckgo (default baidu). \
                 Desktop mode only (requires the desktop app). Parallel calls are safe: each query uses an isolated hidden webview. \
                 Note: this tool never opens or controls a visible browser; for interactive browsing the agent uses BuiltinBrowser* tools on the visible built-in browser and BrowserControl* for the user's external browser; for plain HTTP fetching use WebFetch, and for API-based search use BingSearch / BraveSearch / TavilySearch / SearxngSearch / DuckDuckGoSearch."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search keywords" },
                    "engine": { "type": "string", "description": "Search engine (bing/baidu/google/duckduckgo), default baidu" },
                    "max_results": { "type": "integer", "description": "Maximum number of results (default 10)" }
                },
                "required": ["query"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读网络探索（导航搜索页 + 解析结果），与 ava-toolkit 的 web 抓取工具同
        // 风险级：low 免审批，不触发自动模式的 critical 拦截。
        ToolMetadata::low("network")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let router = Arc::clone(&self.router);
        let logs_dir = self.seat.partition_or_public(&self.data_dir).logs();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let query = arguments
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolFailure::message("缺少 query 参数"))?
                .to_string();
            let engine = arguments
                .get("engine")
                .and_then(Value::as_str)
                .unwrap_or("baidu")
                .to_string();
            let max_results = arguments
                .get("max_results")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .min(50) as usize;
            let tab_id = new_search_tab_id();
            let value = search(&router, &tab_id, &query, &engine, max_results, &logs_dir)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// 执行一次搜索：导航 + 取 HTML + 解析。结果回传后由后台任务尽力销毁一次性
/// 隐藏页面（不阻塞工具返回，省去最多 3s 的关键路径等待）。
async fn search(
    router: &BrowserCommandRouter,
    tab_id: &str,
    query: &str,
    engine: &str,
    max_results: usize,
    logs_dir: &Path,
) -> Result<Value, String> {
    let result = search_inner(router, tab_id, query, engine, max_results, logs_dir).await;
    spawn_close_tab(router, tab_id);
    result
}

/// 后台尽力销毁一次性隐藏搜索页面：失败仅告警（前端已退出/页面不存在等场景无需
/// 补救），保留 3s 短超时避免命令在 pending 表挂满 30s。
fn spawn_close_tab(router: &BrowserCommandRouter, tab_id: &str) {
    let router = router.clone();
    let tab_id = tab_id.to_string();
    tokio::spawn(async move {
        let fut = router.dispatch(&tab_id, BrowserCommand::CloseTab);
        match tokio::time::timeout(std::time::Duration::from_secs(3), fut).await {
            Ok(Ok(_)) => tracing::info!(tab = %tab_id, "WebSearch: 一次性隐藏搜索页面已销毁"),
            Ok(Err(e)) => {
                tracing::warn!(tab = %tab_id, error = %e, "WebSearch: 销毁隐藏搜索页面失败（忽略）")
            }
            Err(_) => tracing::warn!(tab = %tab_id, "WebSearch: 销毁隐藏搜索页面超时（3s，忽略）"),
        }
    });
}

/// 搜索主流程：导航 + 等待 + 取 HTML + 解析。
async fn search_inner(
    router: &BrowserCommandRouter,
    tab_id: &str,
    query: &str,
    engine: &str,
    max_results: usize,
    logs_dir: &Path,
) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let search_url = build_search_url(engine, query)?;
    tracing::info!(query, engine, max_results, %search_url, tab = %tab_id, "WebSearch: 开始搜索");

    // 1. 导航到搜索 URL（前端按 tab_id 前缀自动创建隐藏页面）。
    tracing::info!(tab = %tab_id, %search_url, "WebSearch: 下发 Goto 命令");
    match router
        .dispatch(
            tab_id,
            BrowserCommand::Goto {
                url: search_url.clone(),
            },
        )
        .await?
    {
        BrowserResult { ok: true, .. } => {
            tracing::info!("WebSearch: Goto 导航成功，等待页面加载（2.5s）");
        }
        BrowserResult {
            ok: false, error, ..
        } => {
            let msg = error.unwrap_or_else(|| "导航到搜索页失败".into());
            tracing::warn!(%msg, "WebSearch: Goto 导航失败");
            return Err(msg);
        }
    }

    // 1.5 等待页面加载（native navigate 不阻塞）。这里用固定短等待而非
    // WaitForFunction：WaitForFunction 依赖 evalJs 注入 async 脚本，页面加载
    // 过程中 JS 上下文被替换会中断回调，导致前端 30s 超时挂起。
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;

    // 2. 取整页 HTML（真实浏览器渲染后的 outerHTML）。Content 也是 evalJs，
    // 同样可能在加载中被中断，故用外层 timeout 包裹并重试，避免 30s 挂起。
    let html = fetch_html(router, tab_id).await?;
    tracing::info!(len = html.len(), "WebSearch: 第一次 Content 结果");
    if html.is_empty() {
        // 页面可能仍在加载：再等后重试一次。
        tracing::warn!("WebSearch: 第一次 Content 为空（加载中/回传失败），2.5s 后重试");
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        let retry = fetch_html(router, tab_id).await?;
        tracing::info!(len = retry.len(), "WebSearch: 第二次 Content 结果（重试）");
        if retry.is_empty() {
            tracing::error!(
                "WebSearch: 重试后仍无页面内容 → 报错「浏览器未返回页面内容」（链路日志见 browser_router/browser_eval/browser_command_result）"
            );
            return Err("浏览器未返回页面内容".into());
        }
        return parse_and_build(query, engine, max_results, &retry, started, logs_dir);
    }

    parse_and_build(query, engine, max_results, &html, started, logs_dir)
}

/// 取整页 HTML，用外层 timeout（12s）包裹，超时返回空串而非挂起 30s。
async fn fetch_html(router: &BrowserCommandRouter, tab_id: &str) -> Result<String, String> {
    let fut = async {
        match router.dispatch(tab_id, BrowserCommand::Content).await? {
            // `Content` 命令的 `data` 直接就是整页 HTML 字符串（前端
            // `evalJs("document.documentElement.outerHTML")` 的返回值），无需再取字段。
            BrowserResult { ok: true, data, .. } => {
                let dtype = data
                    .as_ref()
                    .map(|d| match d {
                        Value::String(_) => "string",
                        Value::Null => "null",
                        Value::Bool(_) => "bool",
                        Value::Number(_) => "number",
                        Value::Array(_) => "array",
                        Value::Object(_) => "object",
                    })
                    .unwrap_or("absent");
                let s = data
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_default();
                if dtype != "string" {
                    tracing::warn!(
                        dtype,
                        len = s.len(),
                        "WebSearch: Content data 不是字符串（前端回传类型异常）"
                    );
                }
                Ok(s)
            }
            BrowserResult {
                ok: false, error, ..
            } => {
                let msg = error.unwrap_or_else(|| "获取页面内容失败".into());
                tracing::warn!(%msg, "WebSearch: Content 命令执行失败");
                Err(msg)
            }
        }
    };
    match tokio::time::timeout(std::time::Duration::from_secs(12), fut).await {
        Ok(res) => res,
        Err(_) => {
            tracing::warn!("WebSearch: Content 外层等待超时（12s，前端 evalJs 未在期限内回传）");
            Ok(String::new())
        }
    }
}

/// 解析搜索结果并组装返回结构。
fn parse_and_build(
    query: &str,
    engine: &str,
    max_results: usize,
    html: &str,
    started: std::time::Instant,
    logs_dir: &Path,
) -> Result<Value, String> {
    tracing::info!(html_len = html.len(), engine, "WebSearch: 开始解析 HTML");
    // 诊断落盘：保留最近一次 Content 原始 HTML（覆盖写），用于离线复现解析耗时问题。
    // 日志根按座位分区解析（登录落 users/<uid>/logs，未登录回退公共根）。
    let dump_path = logs_dir.join("websearch-last.html");
    match std::fs::write(&dump_path, html) {
        Ok(_) => tracing::info!(path = %dump_path.display(), "WebSearch: 原始 HTML 已落盘（诊断）"),
        Err(e) => tracing::warn!(error = %e, "WebSearch: 诊断 HTML 落盘失败（忽略）"),
    }
    let engine_type = parse_engine(engine)?;
    let items = SearchParser::parse_html_content(html, &engine_type, max_results)
        .map_err(|e| format!("解析搜索结果失败: {e}"))?;
    tracing::info!(count = items.len(), "WebSearch: 解析完成");
    let results: Vec<Value> = items
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            json!({
                "title": item.title,
                "snippet": item.snippet,
                "link": item.link,
                "rank": idx + 1,
            })
        })
        .collect();

    Ok(json!({
        "query": query,
        "engine": engine,
        "count": results.len(),
        "duration_ms": started.elapsed().as_millis() as u64,
        "results": results,
    }))
}

#[cfg(test)]
#[path = "web_search_tool_tests.rs"]
mod tests;
