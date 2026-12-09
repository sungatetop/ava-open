//! 工具结果裁剪（对齐 dsh compaction-tool-result-pruner）。
//!
//! 溢出自愈前置的确定性修复（无模型调用）：单条工具结果的文本总字符超
//! [`PRUNE_THRESHOLD_CHARS`]（dsh `thresholdChars`）时，保留 head
//! （[`PRUNE_HEAD_CHARS`]）+ [`PRUNE_MARKER`] + tail（[`PRUNE_TAIL_CHARS`]），
//! 中段丢弃——旧工具输出的中段（长文件 dump / 命令日志）对后续任务价值最低，
//! head/tail 已覆盖开头状态与末尾结论。全部 ToolResult 一视同仁（dsh 不分
//! 新旧 / 白名单 / 当前轮次），视图级变换（持久全史不动，幂等重放安全）。
//!
//! 图片卸载（ava 自定扩展；dsh 由 compaction-image-offload 依赖 provider 协议
//! 告知张数，ava 网关无此协议）：溢出路径把 ToolResult 中的 base64 图片块替换
//! 为占位文本——图片经不支持视觉的网关按文本计费（口径差可达十万级 token，
//! 事故复盘 2026-10-11），从最老消息开始逐条卸载直至估算入窗。

use crate::message::{AgentMessage, ToolResultMessage};
use ava_providers::ContentBlock;

use super::tokens::{approx_message_tokens, approx_messages_tokens, image_estimate_tokens};

/// 裁剪标记（dsh `PRUNE_MARKER` 同款文本）。
pub const PRUNE_MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

/// 触发裁剪的单条工具结果文本总字符阈值（dsh `thresholdChars`）。
pub const PRUNE_THRESHOLD_CHARS: usize = 8_192;

/// 裁剪保留的头部字符数（dsh `headChars`）。
pub const PRUNE_HEAD_CHARS: usize = 4_096;

/// 裁剪保留的尾部字符数（dsh `tailChars`）。
pub const PRUNE_TAIL_CHARS: usize = 1_024;

/// 图片卸载占位文本。
pub const IMAGE_OFFLOAD_PLACEHOLDER: &str = "[image content removed to fit context window]";

/// dsh ToolResultPruner 对齐：文本超阈的工具结果做 head/marker/tail 裁剪。
///
/// 返回 `(新视图, 裁剪明细)`；非工具结果消息原样透传，工具结果内非文本块
/// 原位保留，配对字段（tool_call_id/tool_name/details/is_error/
/// added_tool_names）不变（API 配对不变量）。明细按输入切片坐标记录被裁
/// 消息（seq-keyed 入账的数据源，D5）；裁剪幂等——已裁结果重跑不再进明细。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunedEntry {
    /// 被裁消息在输入切片中的索引（调用方映射到全史 seq）。
    pub index: usize,
    /// 裁剪后消息的 shadow price（`approx_message_tokens`）。
    pub price: u32,
}

pub fn prune_tool_results(messages: &[AgentMessage]) -> (Vec<AgentMessage>, Vec<PrunedEntry>) {
    let mut pruned = Vec::new();
    let view = messages
        .iter()
        .enumerate()
        .map(|(idx, m)| match m {
            AgentMessage::ToolResult(tr) => match prune_tool_result(tr) {
                Some(pruned_tr) => {
                    let price = approx_message_tokens(&AgentMessage::ToolResult(pruned_tr.clone()));
                    pruned.push(PrunedEntry { index: idx, price });
                    AgentMessage::ToolResult(pruned_tr)
                }
                None => m.clone(),
            },
            _ => m.clone(),
        })
        .collect();
    (view, pruned)
}

/// 溢出路径图片卸载：从最老消息开始，把 ToolResult 中的图片块替换为占位
/// 文本，直至估算（`overhead_tokens` + 全量本地估算）≤ `limit_tokens`。
///
/// 返回 `(新视图, 卸载明细)`；明细非空即发生卸载（seq-keyed 入账与
/// `pruned_overrides` 持久化的数据源，与文本裁剪同构）。卸尽仍超限时返回
/// 已卸载视图（估算减少量按图片逐条扣减），由调用方落摘要管线兜底。非工具
/// 结果消息与工具结果内非图片块不动，配对字段保留。
pub fn offload_images_until_fit(
    messages: &[AgentMessage],
    overhead_tokens: u32,
    limit_tokens: u32,
) -> (Vec<AgentMessage>, Vec<PrunedEntry>) {
    let mut est = overhead_tokens.saturating_add(approx_messages_tokens(messages));
    if est <= limit_tokens {
        return (messages.to_vec(), Vec::new());
    }
    let mut view = messages.to_vec();
    let mut entries = Vec::new();
    for (idx, m) in view.iter_mut().enumerate() {
        if est <= limit_tokens {
            break;
        }
        let AgentMessage::ToolResult(tr) = m else { continue };
        let saved: u32 = tr
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Image { image_url } => Some(image_estimate_tokens(image_url)),
                _ => None,
            })
            .sum();
        if saved == 0 {
            continue;
        }
        let content = tr
            .content
            .iter()
            .map(|b| match b {
                ContentBlock::Image { .. } => {
                    ContentBlock::Text { text: IMAGE_OFFLOAD_PLACEHOLDER.into() }
                }
                other => other.clone(),
            })
            .collect();
        *m = AgentMessage::ToolResult(ToolResultMessage { content, ..tr.clone() });
        let price = approx_message_tokens(m);
        entries.push(PrunedEntry { index: idx, price });
        est = est.saturating_sub(saved);
    }
    (view, entries)
}

/// 单条确定性裁剪重放（恢复路径 `ensure_pruned_overrides` 用）：与
/// [`prune_tool_results`] 同一规则，文本超阈的 ToolResult 返回已裁形态，
/// 其余恒 `None`（无变化，无需覆盖）。幂等——已裁结果重放返回 `None`。
pub fn replay_prune(message: &AgentMessage) -> Option<AgentMessage> {
    let AgentMessage::ToolResult(tr) = message else { return None };
    prune_tool_result(tr).map(AgentMessage::ToolResult)
}

/// 裁剪单条工具结果：文本总字符 ≤ 阈值原样返回 `None`；超阈时按拼接坐标
/// 保留 `[0, head)` 与 `[total-tail, total)`，中段以 [`PRUNE_MARKER`] 代替
/// （标记只插一次，插在首个发生丢弃的位置）；非文本块原位保留。
fn prune_tool_result(tr: &ToolResultMessage) -> Option<ToolResultMessage> {
    let total: usize = tr
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.chars().count()),
            _ => None,
        })
        .sum();
    if total <= PRUNE_THRESHOLD_CHARS {
        return None;
    }
    let head_end = PRUNE_HEAD_CHARS;
    let tail_start = total - PRUNE_TAIL_CHARS;
    let mut consumed = 0usize;
    let mut marker_inserted = false;
    let mut content = Vec::with_capacity(tr.content.len() + 1);
    for block in &tr.content {
        match block {
            ContentBlock::Text { text } => {
                let start = consumed;
                let len = text.chars().count();
                consumed = start + len;
                // 头段：与 [0, head_end) 的交叠。
                if start < head_end {
                    let take = len.min(head_end - start);
                    if take > 0 {
                        content.push(ContentBlock::Text { text: char_slice(text, 0, take) });
                    }
                }
                // 中段：与 [head_end, tail_start) 的交叠 → 首处插标记。
                if start < tail_start && start + len > head_end && !marker_inserted {
                    marker_inserted = true;
                    content.push(ContentBlock::Text { text: PRUNE_MARKER.into() });
                }
                // 尾段：与 [tail_start, total) 的交叠。
                if start + len > tail_start {
                    let from = tail_start.saturating_sub(start).min(len);
                    if from < len {
                        content.push(ContentBlock::Text { text: char_slice(text, from, len) });
                    }
                }
            }
            _ => content.push(block.clone()),
        }
    }
    Some(ToolResultMessage { content, ..tr.clone() })
}

/// 按字符下标切片（`from`/`to` 为字符坐标，UTF-8 安全）。
fn char_slice(text: &str, from: usize, to: usize) -> String {
    text.chars().skip(from).take(to - from).collect()
}

#[cfg(test)]
#[path = "prune_tests.rs"]
mod tests;
