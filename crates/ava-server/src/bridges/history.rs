//! 读桥：transcript 血缘链 → harness 历史消息。
//!
//! 目标类型是 [`AgentMessage`] 而非 `InputMessage`：harness 的上下文历史与新
//! 消息同构，每轮统一经 `convert_to_llm`（M5 `basic_convert_to_llm`）转 LLM
//! 输入，历史与新消息走同一条转换路径（见设计文档 §4.2 / §7）。

use std::collections::HashMap;
use std::path::Path;

use ava_harness::message::{AgentMessage, AssistantMessage, ToolResultMessage, UserMessage};
use ava_harness::transcript::{TranscriptBlock, TranscriptItem, TranscriptRole, UserPartition};
use ava_providers::{ContentBlock, InputContentBlock};

/// 按会话 id 载入历史消息（`assembly::assemble` 水合入口）。
///
/// 新会话无 JSONL 文件 → 空历史（`TranscriptError` 仅 Io/Json 两变体，按
/// `io::ErrorKind::NotFound` 判定，不引入新错误变体）；损坏/IO 异常显式失败。
pub fn load_history(
    partition: &UserPartition,
    workspace_path: &Path,
    session_id: &str,
) -> Result<Vec<AgentMessage>, String> {
    Ok(load_history_entries(partition, workspace_path, session_id)?
        .into_iter()
        .map(|e| e.message)
        .collect())
}

/// 历史条目：transcript item uuid 与水合后的消息配对（记忆流水线增量提取
/// 按 uuid 定位上次处理位置）。
pub struct HistoryEntry {
    /// 消息所属 item 的 uuid（旧数据 / 测试夹具可能缺失）。
    pub uuid: Option<String>,
    pub message: AgentMessage,
}

/// 按会话 id 载入历史并保留 item uuid 配对（语义同 [`load_history`]，
/// notice / result 元条目与被跳过的消息不产生悬挂条目）。
pub fn load_history_entries(
    partition: &UserPartition,
    workspace_path: &Path,
    session_id: &str,
) -> Result<Vec<HistoryEntry>, String> {
    // butler 以虚拟工作区根运行，transcript 固定在保留目录而非工作区哈希目录。
    let butler_workspace =
        ava_harness::transcript::canonical_workspace_root(&partition.data_dir().join("butler"));
    let store = if workspace_path == butler_workspace.as_path() {
        ava_harness::transcript::SessionStore::butler_in(partition)
    } else {
        ava_harness::transcript::SessionStore::in_partition(partition, workspace_path)
    }
    .map_err(|e| e.to_string())?;
    match store.load(session_id) {
        Ok(session) => Ok(items_to_entries(&active_chain(&session.items))),
        Err(ava_harness::transcript::TranscriptError::Io(e))
            if e.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(Vec::new())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// 按显式目录载入 sidechain 会话历史（子代理 resume 水合入口）。
///
/// sidechain JSONL 落在 `<data_dir>/subagents/` 平铺目录，不归
/// `SessionStore` 的 `projects/<project-dir>` 布局管辖，故绕过 store 直接
/// `read_items`，随后与主会话同源水合：`active_chain`（血缘分叉/缺 uuid/
/// 断链回退线性）+ `items_to_agent_messages`（notice/result 元条目不进
/// 上下文）。文件不存在 → 空历史（首次委派 fresh 启动）；损坏显式失败。
pub fn load_sidechain_history(dir: &Path, session_file: &str) -> Result<Vec<AgentMessage>, String> {
    let path = dir.join(session_file);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let items = ava_harness::transcript::read_items(&path).map_err(|e| e.to_string())?;
    Ok(items_to_agent_messages(&active_chain(&items)))
}

/// 血缘链重建：从末条 item 沿 `parent_uuid` 回溯活跃链（叶 → 根后反转），
/// rewind 分叉后被遗弃的分支不进上下文（对齐 claude-code 会话分叉读侧语义）。
///
/// 容错回退：任一 item 缺 `uuid`（旧数据 / 测试夹具）、链中途断裂（parent 指向
/// 不存在条目）或成环时，线性全量返回，保持旧读取语义。
pub(crate) fn active_chain(items: &[TranscriptItem]) -> Vec<TranscriptItem> {
    if items.iter().any(|i| i.uuid.is_none()) {
        return items.to_vec();
    }
    let by_uuid: HashMap<&str, &TranscriptItem> = items
        .iter()
        .filter_map(|i| i.uuid.as_deref().map(|u| (u, i)))
        .collect();
    let Some(leaf) = items.last() else {
        return Vec::new();
    };
    let mut chain = vec![leaf];
    let mut cursor = leaf;
    while let Some(parent) = cursor.parent_uuid.as_deref() {
        let Some(next) = by_uuid.get(parent).copied() else {
            return items.to_vec(); // 链断裂：回退线性。
        };
        if chain.len() >= items.len() {
            return items.to_vec(); // 成环防御：回退线性。
        }
        chain.push(next);
        cursor = next;
    }
    chain.into_iter().rev().cloned().collect()
}

/// transcript 用户消息块 → 输入内容块（文本直传；附件按 mime 分流图片/文件，
/// 与历史水合同型——重新生成重放同源）。
pub(crate) fn user_blocks_to_input(content: &[TranscriptBlock]) -> Vec<InputContentBlock> {
    let mut out = Vec::new();
    for block in content {
        match block {
            TranscriptBlock::Text { text } => {
                out.push(InputContentBlock::Text { text: text.clone() });
            }
            TranscriptBlock::Attachment { name, path, mime } => {
                if mime.starts_with("image/") {
                    out.push(InputContentBlock::Image {
                        image_url: path.clone(),
                    });
                } else {
                    out.push(InputContentBlock::File {
                        name: name.clone(),
                        file_data: path.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// transcript items → harness 历史消息。
///
/// user / assistant / tool 分别映射为对应 `AgentMessage`；notice 与
/// result/summary 元条目跳过（notice 不进模型上下文）。工具名重建：先前
/// assistant ToolUse 块建
/// `id → name` 映射，缺映射时从归因文本 `[result of X]` 兜底解析。
pub fn items_to_agent_messages(items: &[TranscriptItem]) -> Vec<AgentMessage> {
    items_to_entries(items)
        .into_iter()
        .map(|e| e.message)
        .collect()
}

/// [`items_to_agent_messages`] 的 uuid 配对版：每条产出消息与其所属 item
/// 的 uuid 成对返回（被跳过的消息不产生条目，无悬挂 uuid）。
fn items_to_entries(items: &[TranscriptItem]) -> Vec<HistoryEntry> {
    let mut out: Vec<HistoryEntry> = Vec::new();
    let mut tool_names: HashMap<String, String> = HashMap::new();
    for item in items {
        let Some(msg) = &item.message else { continue };
        match msg.role {
            TranscriptRole::User => {
                // 附件：图片以原件（data URL / 路径）入块（映射见 user_blocks_to_input）。
                let content = user_blocks_to_input(&msg.content);
                if content.is_empty() {
                    continue;
                }
                out.push(entry(
                    item,
                    AgentMessage::User(UserMessage {
                        content,
                        meta: false,
                        queue_id: None,
                    }),
                ));
            }
            TranscriptRole::Assistant => {
                let mut content = Vec::new();
                for block in &msg.content {
                    match block {
                        TranscriptBlock::Text { text } => {
                            content.push(ContentBlock::Text { text: text.clone() });
                        }
                        TranscriptBlock::Thinking { thinking } => {
                            content.push(ContentBlock::Thinking {
                                thinking: thinking.clone(),
                            });
                        }
                        TranscriptBlock::ToolUse { id, name, input } => {
                            tool_names.insert(id.clone(), name.clone());
                            content.push(ContentBlock::ToolUse {
                                id: id.clone(),
                                name: name.clone(),
                                input: input.clone(),
                            });
                        }
                        _ => {}
                    }
                }
                if content.is_empty() {
                    continue;
                }
                // 历史消息 stop_reason/usage/model 取空默认：循环仅凭 ToolUse
                // 块与后续 ToolResult 的配对推进上下文，不依赖历史 stop_reason。
                out.push(entry(
                    item,
                    AgentMessage::Assistant(AssistantMessage {
                        content,
                        ..AssistantMessage::empty("")
                    }),
                ));
            }
            TranscriptRole::Tool => {
                // ToolResult 块为主；Text 块是落盘侧的归因噪声
                // （`[result of X]`，ava-transcript L307-312），仅作 tool_name 兜底。
                let Some(result) = msg.content.iter().find_map(|b| match b {
                    TranscriptBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                        images,
                        added_tool_names,
                    } => Some((tool_use_id, content, is_error, images, added_tool_names)),
                    _ => None,
                }) else {
                    continue;
                };
                let (tool_use_id, raw_content, is_error, images, added_tool_names) = result;
                // 旧落盘兜底：content 以
                // `{`/`[` 开头尝试解析提取嵌图，普通文本原样返回。
                let (text, fallback_images) = restore_tool_result_content(raw_content);
                let images = if images.is_empty() {
                    fallback_images
                } else {
                    images.clone()
                };
                let tool_name = tool_names.get(tool_use_id).cloned().unwrap_or_else(|| {
                    msg.content
                        .iter()
                        .find_map(|b| match b {
                            TranscriptBlock::Text { text } => text
                                .strip_prefix("[result of ")
                                .and_then(|s| s.strip_suffix(']'))
                                .map(str::to_string),
                            _ => None,
                        })
                        .unwrap_or_default()
                });
                let mut content = Vec::new();
                if !text.is_empty() {
                    content.push(ContentBlock::Text { text });
                }
                // 图片以 Image 块进 content：M5 basic_convert 会再压平回
                // `ToolResultContentBlock.images`，写读往返稳定（设计文档 §4.2）。
                for image_url in images {
                    content.push(ContentBlock::Image { image_url });
                }
                out.push(entry(
                    item,
                    AgentMessage::ToolResult(ToolResultMessage {
                        tool_call_id: tool_use_id.clone(),
                        tool_name,
                        content,
                        details: serde_json::Value::Null,
                        is_error: *is_error,
                        // 引入工具重放：写侧随 ToolResult 落盘，此处透传供
                        // 装配 hydration 播种发现集（跨轮直调面恢复）。
                        added_tool_names: added_tool_names.clone(),
                    }),
                ));
            }
            TranscriptRole::Notice => {}
        }
    }
    out
}

/// item 与水合消息配对。
fn entry(item: &TranscriptItem, message: AgentMessage) -> HistoryEntry {
    HistoryEntry {
        uuid: item.uuid.clone(),
        message,
    }
}

/// 恢复时收敛工具结果 content（提取嵌图 JSON，普通文本原样返回）。
///
/// 旧落盘把媒体结果整体 `to_string()` 进 content，原样回填会把 base64 以文本
/// 塞回模型上下文。对以 `{` / `[` 开头的 content 尝试 JSON 解析并提取图片。
fn restore_tool_result_content(raw: &str) -> (String, Vec<String>) {
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            let (text, images) = tool_result_media(&v);
            if !images.is_empty() {
                return (text, images);
            }
        }
    }
    (raw.to_string(), Vec::new())
}

/// 从工具结果值中提取 `(文本, 图片 data URL 列表)`。
fn tool_result_media(content: &serde_json::Value) -> (String, Vec<String>) {
    use serde_json::Value;
    if let Some(s) = content.as_str() {
        return (s.to_string(), Vec::new());
    }
    if let Some(arr) = content.as_array() {
        let mut text = String::new();
        let mut images = Vec::new();
        for block in arr {
            if let Some(img) = block_image_data_url(block) {
                images.push(img);
            } else if let Some(t) = block.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
        }
        return (text, images);
    }
    if let Some(img) = block_image_data_url(content) {
        return (String::new(), vec![img]);
    }
    (content.to_string(), Vec::new())
}

/// 从单个内容块对象中提取图片 data URL。
fn block_image_data_url(block: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let ty = block.get("type").and_then(Value::as_str)?;
    match ty {
        // { type: "image", source: { type: "base64", media_type, data } }
        "image" => {
            let source = block.get("source")?;
            if source.get("type").and_then(Value::as_str) != Some("base64") {
                return None;
            }
            let data = source.get("data").and_then(Value::as_str)?;
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            Some(format!("data:{media_type};base64,{data}"))
        }
        // { type: "image_url", image_url: "..." | { url } }
        "image_url" => {
            let url = block.get("image_url").and_then(|u| {
                u.as_str()
                    .map(str::to_string)
                    .or_else(|| u.get("url").and_then(Value::as_str).map(str::to_string))
            })?;
            Some(url)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
