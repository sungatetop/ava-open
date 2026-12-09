//! 相关性召回。
//!
//! 召回流程：把用户 query + 记忆清单
//! 交给轻量子查询，用 JSON schema 语义强制输出 `selected_memories`（≤5），返回
//! 命中的记忆头。冷启动/失败时回退关键词打分。

use ava_providers::provider::Provider;
use ava_providers::types::{ContentBlockDelta, InputMessage, MessageRequest, ResponseFormat, StreamEvent};
use futures_util::StreamExt;
use serde::Deserialize;

use crate::memory::scan::format_memory_manifest;
use crate::memory::types::MemoryHeader;
use crate::memory::{MemoryError, Result};

/// 召回最多条数。
pub const MAX_SELECTED_MEMORIES: usize = 5;
/// 召回子查询输出上限（token）。
pub const RECALL_MAX_TOKENS: u32 = 256;

/// 子查询系统提示词。
const SELECT_MEMORIES_SYSTEM_PROMPT: &str = "\
You are a memory retriever. Given a user query and a list of available memories, \
select the memories most relevant to the query. Respond with ONLY a JSON object of the form: \
{\"selected_memories\": [\"filename1.md\", \"filename2.md\"]} \
Select at most 5. If none are relevant, return an empty array. \
If a list of recently used tools is provided, do NOT select tool usage references or API docs \
for those tools, but DO still select warnings, gotchas, or known issues about them.";

/// 子查询 JSON 输出结构。
#[derive(Debug, Deserialize)]
struct SelectResult {
    #[serde(default)]
    selected_memories: Vec<String>,
}

/// 通过子查询召回相关记忆。
///
/// - `already_surfaced`：已展示过的文件名，过滤掉让 5 槽花在新候选上。
/// - `recent_tools`：正在使用的工具名（去噪）。
/// - `provider` / `selector_model`：轻量选择模型。
pub async fn find_relevant_memories(
    query: &str,
    headers: &[MemoryHeader],
    already_surfaced: &[String],
    recent_tools: &[String],
    provider: &dyn Provider,
    selector_model: &str,
) -> Result<Vec<MemoryHeader>> {
    let manifest = format_memory_manifest(headers);
    let mut user_content = format!("Query: {query}\n\nAvailable memories:\n{manifest}");
    if !recent_tools.is_empty() {
        user_content.push_str(&format!("\n\nRecently used tools: {}", recent_tools.join(", ")));
    }

    let request = MessageRequest {
        model: selector_model.to_string(),
        max_tokens: RECALL_MAX_TOKENS,
        messages: vec![InputMessage::user_text(user_content)],
        system: Some(SELECT_MEMORIES_SYSTEM_PROMPT.to_string()),
        tools: None,
        tool_choice: None,
        stream: false,
        stream_usage: true,
        temperature: Some(0.0),
        thinking: None,
        reasoning_effort: None,
        reasoning_efforts: None,
        // json_schema 硬约束输出，防止模型自由发挥导致解析失败。
        response_format: Some(ResponseFormat::JsonSchema {
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "selected_memories": {
                        "type": "array",
                        "items": { "type": "string" }
                    }
                },
                "required": ["selected_memories"],
                "additionalProperties": false,
            }),
        }),
        ..MessageRequest::default()
    };

    let text = subquery_text(provider, &request, "recall").await?;
    let selected = match parse_selection(&text) {
        Some(s) => s.selected_memories,
        None => {
            // 解析失败 → 关键词回退。
            return Ok(keyword_relevant_memories(query, headers, already_surfaced));
        }
    };

    let mut out = Vec::new();
    for name in selected {
        if already_surfaced.iter().any(|s| s == &name) {
            continue;
        }
        if let Some(h) = headers.iter().find(|h| h.filename == name) {
            out.push(h.clone());
            if out.len() >= MAX_SELECTED_MEMORIES {
                break;
            }
        }
    }
    Ok(out)
}

/// 从子查询文本中解析 JSON 选择结果。
fn parse_selection(text: &str) -> Option<SelectResult> {
    // 提取首个 `{...}` JSON 对象。
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    let json = &text[start..=end];
    let result: SelectResult = serde_json::from_str(json).ok()?;
    Some(result)
}

/// 关键词打分回退：按 query 与 description/name 的 token 重叠排序。
pub fn keyword_relevant_memories(
    query: &str,
    headers: &[MemoryHeader],
    already_surfaced: &[String],
) -> Vec<MemoryHeader> {
    let q_tokens: Vec<String> = tokenize(query);
    if q_tokens.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(i32, MemoryHeader)> = headers
        .iter()
        .filter(|h| !already_surfaced.iter().any(|s| s == &h.filename))
        .map(|h| {
            let hay = format!("{} {}", h.filename, h.description);
            let hay_lower = hay.to_ascii_lowercase();
            let score = q_tokens
                .iter()
                .filter(|t| hay_lower.contains(t.as_str()))
                .count() as i32;
            (score, h.clone())
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().take(MAX_SELECTED_MEMORIES).map(|(_, h)| h).collect()
}

fn tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(str::to_ascii_lowercase)
        .collect()
}

/// 发送子查询并以流式收集文本（`op` 用于错误前缀）。
///
/// 流式而非 `send_message`：思考型模型（如网关默认开启思考的 DeepSeek V4）在
/// 非流式下生成时间可超过网关上游超时（实测 >60s 返回 504），流式增量返回则无此问题。
async fn subquery_text(provider: &dyn Provider, request: &MessageRequest, op: &str) -> Result<String> {
    let mut stream = provider
        .stream_message(&request.with_streaming(), /*on_retry*/ None)
        .await
        .map_err(|e| MemoryError::Provider(format!("{op} sub-query failed: {e}")))?;
    let mut out = String::new();
    while let Some(ev) = stream.next().await {
        match ev {
            Ok(StreamEvent::ContentBlockDelta {
                delta: ContentBlockDelta::TextDelta { text },
                ..
            }) => out.push_str(&text),
            Ok(StreamEvent::Error { message }) => {
                return Err(MemoryError::Provider(format!("{op} sub-query error: {message}")))
            }
            Err(e) => return Err(MemoryError::Provider(format!("{op} sub-query failed: {e}"))),
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "recall_tests.rs"]
mod tests;
