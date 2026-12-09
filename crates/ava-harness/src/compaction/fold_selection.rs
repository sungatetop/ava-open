//! 折叠选区与 pinned user 推导（对齐 dsh `selectCompactableRange`，设计
//! `docs/ava-server/design/compaction-retention-window-refactor.md` §2.3 / D3）。
//!
//! [`select_fold_range`] 是折叠段的唯一选区入口：从历史尾部向回按消息计价
//! 累加至保留窗预算（`retain_tokens`），保留窗起点经 API 不变量修补后即为
//! 折叠边界 `cutoff`——`[from..cutoff)` 折叠、`[cutoff..len)` 原文保留。
//! **无 user 边界钳制**（dsh 同构）：当前轮中段的工具产出同样可折，更早的
//! user 请求意图由摘要模板捕获。
//!
//! 三个特判对应 dsh 语义：
//! - `retain_tokens == 0`（溢出闩强制全折）→ `cutoff = len`，跳过 pairing
//!   修补与资格下限（此时唯一目标是把请求压回窗口内）；
//! - 保留窗起点落在尾部孤儿工具组（修补越界）→ 整组回退保留
//!   （dsh `toolPairingBalancedBefore` 的等价形态）；
//! - 折叠区间账面价低于 `min_fold_tokens` → 资格不足返回 `None`（零缩减
//!   空转防护——为一条小尾巴做一次真实模型调用得不偿失）。
//!
//! [`pinned_user_text`] 支撑视图头部的 pinned user 合成（D3）：最后一条
//! 非 meta user 已被折入边界之前时，其文本原样回挂视图头部，保证模型在
//! 长压缩后仍直接看到当前任务请求原文。

use crate::message::{AgentMessage, AssistantMessage};
use ava_providers::{ContentBlock, InputContentBlock};

use super::tokens::{approx_message_tokens, approx_messages_tokens};

/// 保留窗 token 预算：floor(输入窗口 × `retain_ratio`)。
///
/// 输入窗口为门控同源的「请求实际可用输入」真值（覆盖直通或标称 − 输出
/// 预留），非标称窗口——保留窗随窗口覆盖自动缩放，200K 窗口默认配置下
/// ≈32K（0.16）。
pub fn retain_window_tokens(input_window: u32, retain_ratio: f64) -> u32 {
    (f64::from(input_window) * retain_ratio) as u32
}

/// 从历史尾部向回圈定保留窗口，返回折叠边界 `cutoff`（全史坐标）：
/// `[from..cutoff)` 折叠、`[cutoff..len)` 原文保留。
///
/// - `from`：扫描下界（既有边界序数，无既有边界传 0）——已摘要范围不重折；
/// - `retain_tokens`：保留窗预算（[`retain_window_tokens`] 派生；0 = 溢出
///   强制全折）；
/// - `min_fold_tokens`：折叠资格下限（被折区间账面价低于此值 → `None`）。
///
/// 返回 `None` 表示无可折叠内容：整段 `[from..len)` 装进保留窗、修补后
/// 折叠范围为空、尾部孤儿组回退触及下界、或资格不足。调用方对 `None`
/// 结束本轮折叠（不视为失败）。
pub fn select_fold_range(
    messages: &[AgentMessage],
    from: usize,
    retain_tokens: u32,
    min_fold_tokens: u32,
) -> Option<usize> {
    if messages.len() <= from {
        return None;
    }
    let cutoff = if retain_tokens == 0 {
        // 溢出闩强制全折：跳过 pairing 修补与资格下限，唯一目标是回窗。
        messages.len()
    } else {
        let mut retained: u32 = 0;
        let mut index = messages.len();
        let mut cursor = messages.len();
        let mut exhausted = true;
        while cursor > from {
            cursor -= 1;
            retained = retained.saturating_add(approx_message_tokens(&messages[cursor]));
            index = cursor;
            if retained >= retain_tokens {
                exhausted = false;
                break;
            }
        }
        if exhausted {
            return None;
        }
        let adjusted = adjust_index_to_preserve_api_invariants(messages, index);
        if adjusted >= messages.len() {
            // 保留窗起点修补越界 = 尾部是孤儿工具组（tool_use 在更早历史，
            // 或起点落在 tool_result 上）→ 整组回退保留（dsh 配对平衡）。
            let group_start = retreat_to_group_start(messages, index);
            if group_start <= from {
                return None;
            }
            group_start
        } else if adjusted <= from {
            return None;
        } else {
            adjusted
        }
    };
    if cutoff <= from {
        return None;
    }
    // 资格下限：折叠区间太小不值得一次真实模型调用（溢出全折不受限）。
    if retain_tokens > 0 && approx_messages_tokens(&messages[from..cutoff]) < min_fold_tokens {
        return None;
    }
    Some(cutoff)
}

/// 尾部孤儿组起点回退：从 `index` 向回找最近的配对安全保留起点。
///
/// 越过连续 tool_result，再越过其所属的带 tool_use assistant（harness 语义：
/// assistant 与其结果在历史中相邻），停在首个不属于该工具组的消息上。
fn retreat_to_group_start(messages: &[AgentMessage], mut index: usize) -> usize {
    loop {
        if matches!(messages.get(index), Some(AgentMessage::ToolResult(_))) {
            if index > 0 {
                index -= 1;
                continue;
            }
            return 0;
        }
        match index.checked_sub(1).and_then(|p| messages.get(p)) {
            Some(AgentMessage::Assistant(a)) if assistant_has_tool_use(a) => index -= 1,
            _ => return index,
        }
    }
}

/// 保留起点向前修补：保证窗口起点不拆散 tool_use/tool_result 配对（API 不变量）。
///
/// cc `adjustIndexToPreserveAPIInvariants` 同构——三种违例均向前收缩窗口：
/// - 起点落在 tool_result 上（其 tool_use 在被折叠前缀内，成孤儿）→ 越过它及
///   其后连续 tool_result 段；
/// - 落在带 tool_use 的 assistant 上（其结果会被折叠）→ 越过该 assistant 及
///   其后连续 tool_result 段（harness 语义：assistant 与其结果在历史中相邻）；
/// - 其余（user / 纯文本 assistant / Custom）即合法起点。
fn adjust_index_to_preserve_api_invariants(messages: &[AgentMessage], mut index: usize) -> usize {
    loop {
        match messages.get(index) {
            Some(AgentMessage::ToolResult(_)) => advance_past_tool_result_group(messages, &mut index),
            Some(AgentMessage::Assistant(a)) if assistant_has_tool_use(a) => {
                advance_past_tool_result_group(messages, &mut index);
            }
            _ => break,
        }
    }
    index
}

/// 越过当前 assistant/tool_result 及其后连续 tool_result 段（原地前移 `index`）。
fn advance_past_tool_result_group(messages: &[AgentMessage], index: &mut usize) {
    *index += 1;
    while matches!(messages.get(*index), Some(AgentMessage::ToolResult(_))) {
        *index += 1;
    }
}

/// assistant 是否携带 tool_use 块（其结果必须与它同窗）。
fn assistant_has_tool_use(a: &AssistantMessage) -> bool {
    a.content.iter().any(|b| matches!(b, ContentBlock::ToolUse { .. }))
}

/// pinned user 文本推导（D3）：最后一条**非 meta** user 已折入 `boundary`
/// 之前 → 其文本块按 `\n` 连接返回；否则 `None`。
///
/// 条件是 `index < boundary`（活跃请求已被折叠才 pin）而非 `< cutoff`——
/// 手动全折（cutoff = len）时若最后 user 就是活跃请求本身，不应重复回挂。
/// 仅取文本块：图片/文件等非文本载荷由摘要模板的附件段覆盖，回挂正文即达
/// 「模型直接看到任务原文」的目的，零 payload 变更。
pub fn pinned_user_text(messages: &[AgentMessage], boundary: usize) -> Option<String> {
    let (index, user) = messages.iter().enumerate().rev().find_map(|(idx, m)| match m {
        AgentMessage::User(u) if !u.meta => Some((idx, u)),
        _ => None,
    })?;
    if index >= boundary {
        return None;
    }
    let text = user
        .content
        .iter()
        .filter_map(|b| match b {
            InputContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
#[path = "fold_selection_tests.rs"]
mod tests;
