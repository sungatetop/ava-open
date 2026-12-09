//! 搜索引擎 HTML 解析器。
//!
//! 用 `scraper` 解析各搜索引擎（DuckDuckGo/Google/Bing/Baidu）
//! 的搜索结果页 HTML，每引擎多组 CSS 选择器逐步降级匹配。纯解析、无 tauri 依赖，
//! 供 `WebSearch`（WebView 抓取）与 `DuckDuckGoSearch`（HTTP 抓取）复用。

use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::fmt;

/// 标准化的搜索结果项。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchItem {
    pub title: String,
    pub snippet: String,
    pub link: String,
}

/// 支持的搜索引擎类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchEngineType {
    DuckDuckGo,
    Google,
    Bing,
    Baidu,
}

impl fmt::Display for SearchEngineType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuckDuckGo => write!(f, "duckduckgo"),
            Self::Google => write!(f, "google"),
            Self::Bing => write!(f, "bing"),
            Self::Baidu => write!(f, "baidu"),
        }
    }
}

/// 由引擎名解析为 `SearchEngineType`。
pub fn parse_engine(engine: &str) -> Result<SearchEngineType, String> {
    match engine.trim().to_ascii_lowercase().as_str() {
        "bing" => Ok(SearchEngineType::Bing),
        "baidu" => Ok(SearchEngineType::Baidu),
        "google" => Ok(SearchEngineType::Google),
        "duckduckgo" | "duckduck" | "ddg" => Ok(SearchEngineType::DuckDuckGo),
        other => Err(format!("不支持的搜索引擎: {other}")),
    }
}

/// 按引擎构造搜索 URL（查询参数经 urlencoding 编码）。
pub fn build_search_url(engine: &str, query: &str) -> Result<String, String> {
    let encoded = urlencoding::encode(query);
    match engine.trim().to_ascii_lowercase().as_str() {
        "bing" => Ok(format!("https://www.bing.com/search?q={encoded}")),
        "baidu" => Ok(format!("https://www.baidu.com/s?wd={encoded}")),
        "google" => Ok(format!("https://www.google.com/search?q={encoded}")),
        "duckduckgo" | "duckduck" | "ddg" => {
            // DuckDuckGo HTML 版本对自动化更友好。
            Ok(format!("https://html.duckduckgo.com/html/?q={encoded}"))
        }
        other => Err(format!("不支持的搜索引擎: {other}")),
    }
}

pub struct SearchParser;

impl SearchParser {
    /// 解析搜索引擎 HTML 响应为搜索结果列表。
    pub fn parse_html_content(
        html: &str,
        engine: &SearchEngineType,
        max_results: usize,
    ) -> Result<Vec<SearchItem>, String> {
        let document = Html::parse_document(html);
        match engine {
            SearchEngineType::DuckDuckGo => Self::parse_duckduckgo(&document, max_results),
            SearchEngineType::Google => Self::parse_google(&document, max_results),
            SearchEngineType::Bing => Self::parse_bing(&document, max_results),
            SearchEngineType::Baidu => Self::parse_baidu(&document, max_results),
        }
    }

    fn parse_duckduckgo(document: &Html, max_results: usize) -> Result<Vec<SearchItem>, String> {
        let result_selectors = ["table.result-stable", ".result", "tr"];
        for selector_str in result_selectors {
            let result_selector = Selector::parse(selector_str)
                .map_err(|e| format!("无效选择器 {selector_str}: {e}"))?;
            let items: Vec<_> = document.select(&result_selector).collect();
            if items.is_empty() {
                continue;
            }
            let title_selector =
                Selector::parse("a.result-link, .result__a").map_err(|e| e.to_string())?;
            let snippet_selector =
                Selector::parse(".result-snippet, .result__snippet").map_err(|e| e.to_string())?;

            let mut results = Vec::new();
            for result in items.into_iter().take(max_results) {
                if let Some(title_node) = result.select(&title_selector).next() {
                    let title = title_node.text().collect::<Vec<_>>().join("").trim().to_string();
                    let link = title_node.value().attr("href").unwrap_or("");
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

    fn parse_google(document: &Html, max_results: usize) -> Result<Vec<SearchItem>, String> {
        let result_selector =
            Selector::parse("div.g, div[data-sokoban-container]").map_err(|e| e.to_string())?;
        let title_selector = Selector::parse("h3, a > h3").map_err(|e| e.to_string())?;
        let link_selector = Selector::parse("a").map_err(|e| e.to_string())?;
        let snippet_selector =
            Selector::parse("div[style*='-webkit-line-clamp'], span, div.s").map_err(|e| e.to_string())?;

        let mut results = Vec::new();
        for result in document.select(&result_selector).take(max_results) {
            if let Some(title_node) = result.select(&title_selector).next() {
                let title = title_node.text().collect::<Vec<_>>().join("").trim().to_string();
                let link = result
                    .select(&link_selector)
                    .next()
                    .and_then(|a| a.value().attr("href"))
                    .unwrap_or("")
                    .to_string();
                let snippet = result
                    .select(&snippet_selector)
                    .map(|n| n.text().collect::<Vec<_>>().join(""))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_string();
                if !title.is_empty() && !link.is_empty() {
                    results.push(SearchItem { title, snippet, link });
                }
            }
        }
        Ok(results)
    }

    fn parse_bing(document: &Html, max_results: usize) -> Result<Vec<SearchItem>, String> {
        let result_selectors = [
            "ol#b_results > li.b_algo",
            "#b_results .b_algo",
            "li.b_algo",
            ".b_algo",
            "main > ol > li",
            "#b_results > li",
        ];
        for selector_str in result_selectors {
            let result_selector = Selector::parse(selector_str)
                .map_err(|e| format!("无效选择器 {selector_str}: {e}"))?;
            let items: Vec<_> = document.select(&result_selector).collect();
            if items.is_empty() {
                continue;
            }
            let title_selector = Selector::parse("h2 a").map_err(|e| e.to_string())?;
            let snippet_selector =
                Selector::parse(".b_caption p, .b_snippet, p").map_err(|e| e.to_string())?;

            let mut results = Vec::new();
            for result in items.into_iter().take(max_results) {
                if let Some(title_node) = result.select(&title_selector).next() {
                    let title = title_node.text().collect::<Vec<_>>().join("").trim().to_string();
                    let link = title_node.value().attr("href").unwrap_or("").to_string();
                    let snippet = result
                        .select(&snippet_selector)
                        .map(|n| n.text().collect::<Vec<_>>().join(""))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .trim()
                        .to_string();
                    if !title.is_empty() && !link.is_empty() {
                        results.push(SearchItem { title, snippet, link });
                    }
                }
            }
            if !results.is_empty() {
                return Ok(results);
            }
        }
        Ok(Vec::new())
    }

    fn parse_baidu(document: &Html, max_results: usize) -> Result<Vec<SearchItem>, String> {
        let result_selectors = [
            "div.result",
            "div.c-container",
            ".result-op",
            "div[class*='result']",
        ];
        for selector_str in result_selectors {
            let result_selector = Selector::parse(selector_str)
                .map_err(|e| format!("无效选择器 {selector_str}: {e}"))?;
            let items: Vec<_> = document.select(&result_selector).collect();
            if items.is_empty() {
                continue;
            }
            let title_selector = Selector::parse("h3 a, a.t, a").map_err(|e| e.to_string())?;
            let snippet_selector =
                Selector::parse(".c-abstract, .content-right_8Zs8p, .c-span-last, span")
                    .map_err(|e| e.to_string())?;

            let mut results = Vec::new();
            for result in items.into_iter().take(max_results) {
                if let Some(title_node) = result.select(&title_selector).next() {
                    let title = title_node.text().collect::<Vec<_>>().join("").trim().to_string();
                    let link = title_node.value().attr("href").unwrap_or("").to_string();
                    let snippet = result
                        .select(&snippet_selector)
                        .map(|n| n.text().collect::<Vec<_>>().join(""))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .trim()
                        .to_string();
                    if !title.is_empty() && !link.is_empty() {
                        results.push(SearchItem { title, snippet, link });
                    }
                }
            }
            if !results.is_empty() {
                return Ok(results);
            }
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
#[path = "search_parser_tests.rs"]
mod tests;
