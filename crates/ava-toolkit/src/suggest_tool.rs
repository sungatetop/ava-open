//! `ToolSuggest` 内置工具 — 按自然语言任务描述建议可用工具（工具发现）。
//!
//! 与 `ToolSearch` 的区别：
//! - `ToolSearch` 面向 **deferred 工具**，返回完整 schema 供 `ExecuteDeferredTool` 装配；
//! - `ToolSuggest` 面向**全部工具**（核心 + deferred + MCP 等），根据任务意图给出
//!   排名建议（名称 / 描述 / 分类 / 暴露面），帮助模型判断「该用什么工具」，不返回完整 schema。
//!
//! 评分复用 `ToolSearchHandlerCache` 的 BM25 风格 IDF 加权（越稀有的词权重越高），
//! 但检索文本来自 `ToolSearchInfo::search_text`
//! （名称 + 描述 + 额外关键词），覆盖注册表内全部工具。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查，执行体
//! 收口为 `run_suggest` 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::{ToolMetadata, ToolRegistry, ToolSearchInfo};
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// `ToolSuggest`：按任务描述建议可用工具。
pub struct ToolSuggest {
    registry: Arc<dyn ToolRegistry>,
}

/// 中文任务词 → 英文检索词扩展表。
///
/// 注册表检索语料（`search_text` = 名称 + 描述 + 分类）为英文，中文任务描述
/// 直接分词后无法命中（如「桌面自动化，控制鼠标键盘」）。按中文关键词扩展出
/// 英文同义检索词后再参与 BM25 评分，覆盖常见任务域。
const ZH_TASK_ALIASES: &[(&str, &[&str])] = &[
    ("桌面", &["computer", "desktop", "mouse", "keyboard", "screenshot"]),
    ("截屏", &["computer", "screenshot", "screen"]),
    ("截图", &["computer", "screenshot", "image"]),
    ("鼠标", &["computer", "mouse", "click"]),
    ("键盘", &["computer", "keyboard", "type"]),
    ("自动化", &["automation", "computer"]),
    ("浏览器", &["browser", "web", "page"]),
    ("网页", &["web", "browser", "fetch", "url"]),
    ("搜索", &["search", "web", "query", "find"]),
    ("检索", &["search", "grep", "find"]),
    ("文件", &["file", "read", "write", "directory"]),
    ("读取", &["read", "file"]),
    ("写入", &["write", "file", "edit"]),
    ("编辑", &["edit", "write", "file"]),
    ("目录", &["list", "directory", "dir"]),
    ("视频", &["video", "generate"]),
    ("图像", &["image", "generate"]),
    ("图片", &["image", "generate"]),
    ("语音", &["speech", "voice", "audio"]),
    ("音乐", &["music", "generate"]),
    ("记忆", &["memory", "recall", "save"]),
    ("技能", &["skill"]),
    ("计划", &["plan", "propose", "todo"]),
    ("待办", &["todo", "task"]),
    ("提问", &["ask", "question", "user"]),
    ("实例", &["a2a", "instance"]),
];

impl ToolSuggest {
    pub fn new(registry: Arc<dyn ToolRegistry>) -> Self {
        Self { registry }
    }
}

/// 按自然语言描述对工具评分（BM25 风格 IDF 加权，复用 `ToolSearchHandlerCache`）。
fn score_infos(
    infos: &[ToolSearchInfo],
    query: &str,
    max_results: usize,
) -> Vec<(usize, ToolSearchInfo)> {
    let mut terms: Vec<String> = query
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .map(str::trim)
        .filter(|t| t.len() >= 2)
        .map(std::string::ToString::to_string)
        .collect();
    // 中文任务词扩展（见 `ZH_TASK_ALIASES`）后去重。
    for (zh, aliases) in ZH_TASK_ALIASES {
        if query.contains(zh) {
            terms.extend(aliases.iter().map(|s| (*s).to_string()));
        }
    }
    terms.sort();
    terms.dedup();
    if terms.is_empty() {
        return Vec::new();
    }
    // IDF：稀有词权重更高（在全部工具集合上计算）。
    let idf = compute_idf(infos, &terms);
    let mut scored: Vec<(usize, ToolSearchInfo)> = infos
        .iter()
        .cloned()
        .filter_map(|info| {
            let score = score_info(&info, &terms, &idf);
            (score > 0).then_some((score, info))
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

fn compute_idf(infos: &[ToolSearchInfo], terms: &[String]) -> std::collections::HashMap<String, f32> {
    let total = infos.len().max(1) as f32;
    let mut df: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for info in infos {
        let text = info.search_text.to_lowercase();
        let mut seen: Vec<String> = Vec::new();
        for term in terms {
            if text.contains(term) && !seen.contains(term) {
                seen.push(term.clone());
                *df.entry(term.clone()).or_insert(0) += 1;
            }
        }
    }
    terms
        .iter()
        .map(|term| {
            let df = *df.get(term).unwrap_or(&0) as f32;
            let idf = ((total + 1.0) / (df + 1.0)).ln() + 1.0;
            (term.clone(), idf)
        })
        .collect()
}

fn score_info(info: &ToolSearchInfo, terms: &[String], idf: &std::collections::HashMap<String, f32>) -> usize {
    let name_lower = info.name.to_lowercase();
    let text_lower = info.search_text.to_lowercase();
    let mut score = 0;
    for term in terms {
        let idf_w = idf.get(term).copied().unwrap_or(1.0);
        if name_lower == *term {
            score += 8; // 名称完全匹配
        } else if name_lower.contains(term) {
            score += 4; // 名称包含
        }
        if text_lower.contains(term) {
            score += (3.0 * idf_w) as usize; // 描述/关键词命中（IDF 加权）
        }
    }
    score
}

impl AgentTool for ToolSuggest {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ToolSuggest".into(),
            description: Some(
                "Suggest available tools for a natural-language task description (tool discovery).\n\n\
                 **When to use:**\n\
                 - When unsure which tool fits a task (e.g., 'how do I search the codebase?')\n\
                 - When planning a multi-step task and want to see available capabilities\n\
                 - To discover MCP-provided tools by capability\n\n\
                 **Difference from ToolSearch:** ToolSuggest ranks ALL tools (core + deferred + MCP)\n\
                 by relevance to your task and returns lightweight suggestions (name / description /\n\
                 category / exposure). It does NOT return full schemas. Use ToolSearch for complete\n\
                 schemas of deferred tools before ExecuteDeferredTool."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "Natural-language description of the task (e.g., 'generate a video', 'search for a bug in the auth module')."
                    },
                    "max_results": {
                        "type": "integer",
                        "description": "Maximum number of suggestions to return. Default: 8, Max: 30.",
                        "default": 8
                    }
                },
                "required": ["task"]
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
        let registry = self.registry.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_suggest(registry.as_ref(), arguments).map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// ToolSuggest 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_suggest(registry: &dyn ToolRegistry, arguments: Value) -> Result<Value, String> {
    let task = arguments["task"]
        .as_str()
        .ok_or("task parameter is required")?;
    let max_results = arguments["max_results"].as_u64().unwrap_or(8).min(30) as usize;

    let infos = registry.search_infos();
    if infos.is_empty() {
        return Ok(json!({
            "status": "empty",
            "message": "No tools are available in the registry."
        }));
    }

    let matches = score_infos(&infos, task, max_results);
    if matches.is_empty() {
        return Ok(json!({
            "status": "not_found",
            "message": format!("No tools match the task: '{}'", task),
            "tip": "Try different words, or list all tools with a generic task like 'all tools'."
        }));
    }

    let tools: Vec<Value> = matches
        .iter()
        .map(|(_, info)| {
            // 直出标签由注册表判定（全局核心名单 ∪ 场景启用集）。
            let exposure = if registry.is_direct(&info.name) {
                "direct"
            } else {
                "deferred"
            };
            json!({
                "name": info.name,
                "description": info.definition.description,
                "exposure": exposure,
                "usage_hint": if exposure == "deferred" {
                    format!("Deferred tool: use ToolSearch select:{} then ExecuteDeferredTool", info.name)
                } else {
                    format!("Call directly: {}", info.name)
                }
            })
        })
        .collect();

    Ok(json!({
        "status": "success",
        "task": task,
        "suggested_count": tools.len(),
        "tools": tools,
    }))
}

#[cfg(test)]
#[path = "suggest_tool_tests.rs"]
mod tests;
