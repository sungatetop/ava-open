//! 压缩后重注入（cc post-compact restoration，compact.ts L1450-1516）。
//!
//! 折叠边界提交后收集被折叠段中仍相关的材料，随 [`super::PersistedCompaction`]
//! 落盘，并在 [`super::strategy::build_view`] 重建视图时以 `<system-reminder>`
//! 框架包裹（meta user 消息）追加于摘要之后（不拼入 summary 文本，避免污染摘要
//! 与「压缩后 token」观感；视图层合成不落盘，与 cc post-compact restoration 同构）：
//! - **文件**：被折叠段读取类工具（ReadFile/PdfRead/ViewImage）访问过、保留段
//!   未再读的文件，按最近访问排序取 ≤[`POST_COMPACT_MAX_FILES_TO_RESTORE`] 个，
//!   重读当前内容，总预算 [`POST_COMPACT_TOKEN_BUDGET`]（字节/4 口径）；
//! - **plan**：被折叠段存在写入 `.ava/plans/` 的写类调用时重读计划文件当前内容
//!   （plan mode 的计划以文件为载体，折叠丢失会破坏后续迭代）；
//! - **跳过**（注明理由）：skills 与 MCP instructions——ava 均经 system prompt
//!   注入（overhead，不在可折叠历史内，消息史无调用痕迹）；async agents /
//!   deferred tools ava 无等价概念。

use std::path::{Path, PathBuf};

use crate::message::AgentMessage;
use ava_providers::ContentBlock;
use serde::{Deserialize, Serialize};

/// 最多恢复的文件数（cc `POST_COMPACT_MAX_FILES_TO_RESTORE`）。
pub const POST_COMPACT_MAX_FILES_TO_RESTORE: usize = 5;
/// 重注入总预算（token；cc `POST_COMPACT_TOKEN_BUDGET`，文本按字节/4 估算）。
pub const POST_COMPACT_TOKEN_BUDGET: u32 = 50_000;

/// 读取类工具：结果即文件内容，折叠后模型失去文件上下文。
const READ_TOOLS: &[&str] = &["ReadFile", "PdfRead", "ViewImage"];
/// 写入类工具：plan 文件经其落盘，留下调用痕迹。
const WRITE_TOOLS: &[&str] = &["WriteFile", "EditFile"];

/// 重注入附件（随 payload 落盘；重建视图时追加为摘要后的 user 消息）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReinjectAttachment {
    /// 重读的文件（最近访问序；content 为压缩提交时的当前内容）。
    pub files: Vec<ReinjectFile>,
    /// plan mode 计划文件当前内容（折叠段含 plan 写入时收集）。
    pub plan: Option<String>,
}

/// 单个重注入文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReinjectFile {
    pub path: String,
    pub content: String,
}

/// 收集压缩后重注入材料（`new_index` = 新边界序数，折叠段 = `messages[..new_index]`，
/// 保留段 = `messages[new_index..]`）。无可收集材料返回 `None`。
pub fn collect_reinject(
    all_messages: &[AgentMessage],
    new_index: usize,
    ws_root: &Path,
) -> Option<ReinjectAttachment> {
    let split = new_index.min(all_messages.len());
    let folded = &all_messages[..split];
    let retained = &all_messages[split..];
    // 保留段已读路径：跳过（近期上下文仍持有原文，重注入反而冗余）。
    let retained_paths: Vec<String> = tool_input_paths(retained.iter(), READ_TOOLS);
    // 被折叠段文件路径（最近访问序 = 逆序遍历），去重并跳过保留段已读。
    let mut paths: Vec<String> = Vec::new();
    for path in tool_input_paths(folded.iter().rev(), READ_TOOLS) {
        if !retained_paths.contains(&path) && !paths.contains(&path) {
            paths.push(path);
        }
    }
    // 重读当前内容，预算内取前 N 个（超出预算即停：后续文件更旧）。
    let mut files = Vec::new();
    let mut used_tokens = 0u32;
    for path in paths.into_iter().take(POST_COMPACT_MAX_FILES_TO_RESTORE) {
        let Some(content) = read_file(ws_root, &path) else { continue };
        let cost = (content.len() / 4) as u32;
        if used_tokens + cost > POST_COMPACT_TOKEN_BUDGET {
            break;
        }
        used_tokens += cost;
        files.push(ReinjectFile { path, content });
    }
    // plan：折叠段最近一次写入的 plan 文件（当前内容为准）。
    let plan = tool_input_paths(folded.iter().rev(), WRITE_TOOLS)
        .into_iter()
        .find(|p| is_plan_path(p))
        .and_then(|p| read_file(ws_root, &p));
    if files.is_empty() && plan.is_none() {
        return None;
    }
    Some(ReinjectAttachment { files, plan })
}

/// 重注入材料文本（`<file path>` 标签语义保留；外层框架包裹由 build_view 统一
/// 施加，文件以 text 块形态承载——ava 输入模型无 file 块变体）。
pub fn reinject_message_text(att: &ReinjectAttachment) -> String {
    let mut text =
        String::from("Files and plan read before compaction, restored for reference:");
    for f in &att.files {
        text.push_str(&format!("\n\n<file path=\"{}\">\n{}\n</file>", f.path, f.content));
    }
    if let Some(plan) = &att.plan {
        text.push_str(&format!("\n\n<plan>\n{plan}\n</plan>"));
    }
    text
}

/// 依次提取消息流中目标工具调用输入的 `path` 字段（ava 读/写类工具统一 `path`）。
fn tool_input_paths<'a, T: Iterator<Item = &'a AgentMessage>>(
    messages: T,
    tools: &[&str],
) -> Vec<String> {
    messages
        .flat_map(|m| match m {
            AgentMessage::Assistant(a) => a
                .content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse { name, input, .. } if tools.contains(&name.as_str()) => {
                        input.get("path").and_then(|p| p.as_str()).map(str::to_string)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect()
}

/// 路径解析：绝对路径直读；相对路径挂工作区根。读取失败返回 `None`（调用方跳过）。
fn read_file(ws_root: &Path, path: &str) -> Option<String> {
    let p = Path::new(path);
    let abs: PathBuf = if p.is_absolute() { p.to_path_buf() } else { ws_root.join(p) };
    std::fs::read_to_string(abs).ok()
}

/// plan 文件路径判定（plan mode 计划以 `.ava/plans/` 为约定目录，分隔符归一）。
fn is_plan_path(path: &str) -> bool {
    path.replace('\\', "/").contains(".ava/plans/")
}

#[cfg(test)]
#[path = "reinject_tests.rs"]
mod tests;
