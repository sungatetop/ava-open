//! transcript 会话内容解析与文件定位辅助（消息映射 / 工具结果还原 / uuid 时间
//! 提取 / 会话 JSONL 定位）。
//!
//! 除 [`find_session_path`]（目录扫描）外均为无 IO 的纯函数，供会话历史回读
//! （`sessions`）与子智能体 sidechain 历史组装复用。

use std::collections::HashMap;
use std::path::PathBuf;

use ava_harness::transcript::{TranscriptBlock, TranscriptRole, UserPartition};

use super::time::now_str;

/// 在分区的项目哈希目录中查找某会话的 JSONL 文件。
///
/// 数据布局见 `ava_harness::transcript` 的目录约定（`<partition>/projects/<project-dir>/<id>.jsonl`）；
/// 调用方无工作区上下文（如按 id 导出/回读/压缩）时经此跨项目定位。
/// 分区由调用方显式传入（登录用户分区 / 公共分区），本函数不再读取进程级
/// 当前用户（B3 用户分区去进程级化）。
pub(crate) fn find_session_path(partition: &UserPartition, id: &str) -> Option<PathBuf> {
    let projects = partition.projects();
    let entries = std::fs::read_dir(&projects).ok()?;
    for dir in entries.filter_map(std::result::Result::ok) {
        let p = dir.path().join(format!("{id}.jsonl"));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// 从 transcript uuid（`ava-<unix_ms>-<seq>`，见 [`ava_harness::transcript`] 的 uuid 生成）提取落盘
/// 毫秒时间戳字符串；非 ava 前缀 / 解析失败时回退当前时刻（旧数据兼容）。
/// transcript 行本身不携带时间，uuid 毫秒是消息真实落盘时刻的唯一还原来源。
pub(crate) fn timestamp_from_uuid(uuid: &str) -> String {
    uuid.strip_prefix("ava-")
        .and_then(|s| s.split('-').next())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .map(String::from)
        .unwrap_or_else(now_str)
}

/// 从 Tool 角色 transcript 内容块提取工具展示字段：
/// `(tool_name, is_error, tool_use_id, images)`（纯函数，便于单测）。
///
/// 工具名从 "[result of X]" 文本块提取；状态由 is_error 决定；tool_use_id 用于
/// 与父 assistant 的 ToolUse 块精确匹配；images 为工具结果结构化图片
/// （§9-1 落盘 images 字段；旧数据无该字段，由前端 detectMedia 兜底解析 content）。
pub(crate) fn extract_tool_fields(
    content: &[TranscriptBlock],
) -> (Option<String>, bool, Option<String>, Vec<String>) {
    let tool_name = content.iter().find_map(|b| match b {
        TranscriptBlock::Text { text } => text
            .strip_prefix("[result of ")
            .and_then(|s| s.strip_suffix(']'))
            .map(String::from),
        _ => None,
    });
    let is_error = content.iter().any(|b| match b {
        TranscriptBlock::ToolResult { is_error, .. } => *is_error,
        _ => false,
    });
    let tool_use_id = content.iter().find_map(|b| match b {
        TranscriptBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
        _ => None,
    });
    let images = content
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::ToolResult { images, .. } => Some(images.clone()),
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    (tool_name, is_error, tool_use_id, images)
}

/// 沿 parent_uuid 链向上查找，定位发起本次工具调用的 assistant 消息中的 ToolUse 块，
/// 返回其 input 参数，用于历史回读时还原工具调用上下文（如 WriteFile 的 path 等）。
///
/// 匹配规则：结果条目携带 `tool_use_id` 时**仅按 id 精确匹配**——同名兜底会在并行
/// 同名调用（如一轮内两次 WebSearch）场景把首个同名 ToolUse 的参数错配给后续调用，
/// 导致 UI 展示的 query 与实际执行的不一致；仅旧数据（无 id）才按工具名兜底。
pub(crate) fn find_tool_args(
    item: &ava_harness::transcript::TranscriptItem,
    tool_name: Option<&str>,
    tool_use_id: Option<&str>,
    items_by_uuid: &HashMap<&str, &ava_harness::transcript::TranscriptItem>,
) -> Option<serde_json::Value> {
    let mut parent_uuid = item.parent_uuid.as_deref();
    let mut depth = 0usize;
    while let Some(pid) = parent_uuid {
        if depth >= 8 {
            break;
        }
        depth += 1;
        let parent = items_by_uuid.get(pid)?;
        if let Some(pmsg) = parent.message.as_ref() {
            if pmsg.role == TranscriptRole::Assistant {
                for block in &pmsg.content {
                    if let TranscriptBlock::ToolUse { id, name, input } = block {
                        let matched = match tool_use_id {
                            Some(tid) => tid == id,
                            None => tool_name.map(|t| t == name).unwrap_or(false),
                        };
                        if matched {
                            return Some(input.clone());
                        }
                    }
                }
            }
        }
        parent_uuid = parent.parent_uuid.as_deref();
    }
    None
}

/// 子智能体工具名集合（与引擎 `emit_subagent_start_if_needed` 保持一致）。
pub(crate) fn is_subagent_tool(name: &str) -> bool {
    matches!(name, "SpawnAgent" | "Worker" | "DelegateToExpert")
}

/// 从子智能体工具结果 JSON 提取 `(agent_id, output)`。
///
/// 顶层 `{"output":...,"agentId":...}` 为现行契约（`SpawnAgent` 单任务与
/// `DelegateToExpert` 同构）；数组 `{"results":[...]}` 仅用于历史 transcript 回放。
pub(crate) fn parse_subagent_result(parsed: &serde_json::Value) -> Option<(String, String)> {
    let pick = |v: &serde_json::Value| -> Option<(String, String)> {
        let agent_id = v
            .get("agentId")
            .and_then(serde_json::Value::as_str)?
            .to_string();
        let output = v
            .get("output")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        Some((agent_id, output))
    };
    pick(parsed).or_else(|| {
        parsed
            .get("results")
            .and_then(serde_json::Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(pick)
    })
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
