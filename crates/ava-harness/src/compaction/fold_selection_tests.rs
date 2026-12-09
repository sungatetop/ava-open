//! `fold_selection` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! token 算术：user 文本 4 ASCII 字符 =
//! 1 token（`"a".repeat(400)` = 100t），tool_result 2 字符 = 1 token
//! （`"x".repeat(400)` = 200t），JSON 3 字符 = 1 token。

#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::{adjust_index_to_preserve_api_invariants, pinned_user_text, retain_window_tokens, select_fold_range};
use crate::message::{AgentMessage, AssistantMessage, ToolResultMessage, UserMessage};
use ava_providers::{ContentBlock, InputContentBlock};

/// 纯文本 user 消息（ASCII，4 字符 = 1 token）。
fn user_msg(chars: usize) -> AgentMessage {
    AgentMessage::user_text("a".repeat(chars))
}

/// 纯文本 tool_result（ASCII，2 字符 = 1 token）。
fn tr_msg(id: &str, chars: usize) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: id.into(),
        tool_name: "Echo".into(),
        content: vec![ContentBlock::Text { text: "x".repeat(chars) }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

/// 带 tool_use 块的 assistant（JSON 参数按 3 字符 = 1 token 计价）。
fn assistant_tool_use(id: &str, json_arg_chars: usize) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: "Echo".into(),
            input: serde_json::json!({ "msg": "x".repeat(json_arg_chars) }),
        }],
        ..AssistantMessage::empty("test")
    })
}

#[test]
fn retain_window_tokens_floors_ratio_product() {
    assert_eq!(retain_window_tokens(200_000, 0.16), 32_000);
    assert_eq!(retain_window_tokens(250, 0.16), 40);
    assert_eq!(retain_window_tokens(200_001, 0.16), 32_000);
}

#[test]
fn selects_cutoff_at_retain_boundary() {
    // 6 × user 5_000c（各 1_250t）；尾部累计 1_250 → 2_500 → 3_750 ≥ 3_200
    // 停在 index=3；user 为合法起点，修补不动 → cutoff=3。
    let messages: Vec<_> = (0..6).map(|_| user_msg(5_000)).collect();
    assert_eq!(select_fold_range(&messages, 0, 3_200, 1_000), Some(3));
}

#[test]
fn exhausted_or_from_clamped_range_returns_none() {
    let messages: Vec<_> = (0..6).map(|_| user_msg(5_000)).collect();
    // 整段 7_500t 恰好装进保留窗：累计至 index=0，`adjusted <= from` → None。
    assert_eq!(select_fold_range(&messages, 0, 7_500, 0), None);
    // 保留窗超过整段：扫描耗尽 → None。
    assert_eq!(select_fold_range(&messages, 0, 7_600, 0), None);
    // 扫描下界触及/越过历史末端。
    assert_eq!(select_fold_range(&messages, 6, 100, 0), None);
    assert_eq!(select_fold_range(&messages, 7, 100, 0), None);
}

#[test]
fn zero_retain_forces_full_fold_skipping_gates() {
    // 溢出闩路径：retain=0 直接全折，min_fold 再大也不拦。
    let messages = vec![user_msg(400), tr_msg("c1", 400), user_msg(400)];
    assert_eq!(select_fold_range(&messages, 0, 0, u32::MAX), Some(3));
}

#[test]
fn pairing_repair_advances_past_orphan_result() {
    // [u0(100t), T1(200t), u1(100t), T2(200t)]，retain=400：尾部累计 200 → 300
    // → 500 ≥ 400 停在 index=1（落在孤儿 tool_result 上）→ 修补前移越过 T1
    // → cutoff=2，折叠 [u0, T1]。
    let messages = vec![
        user_msg(400),
        tr_msg("c1", 400),
        user_msg(400),
        tr_msg("c2", 400),
    ];
    assert_eq!(select_fold_range(&messages, 0, 400, 100), Some(2));
}

#[test]
fn orphan_tail_group_retreats_whole() {
    // [u0(100t), A(tool_use ≈137t), T(200t)]，retain=200：累计恰在 T 停下
    // → 修补越过 T 越界（=len）→ 尾部孤儿组整组回退：T → A（其前无
    // tool_use assistant）→ group_start=1 → cutoff=1，保留 [A, T]。
    let messages = vec![user_msg(400), assistant_tool_use("c1", 400), tr_msg("c1", 400)];
    assert_eq!(select_fold_range(&messages, 0, 200, 50), Some(1));
}

#[test]
fn orphan_retreat_touching_from_returns_none() {
    // [A(tool_use), T] 且 from=0：修补越界后整组回退触及下界 → 无可折。
    let messages = vec![assistant_tool_use("c1", 400), tr_msg("c1", 400)];
    assert_eq!(select_fold_range(&messages, 0, 200, 0), None);
}

#[test]
fn min_fold_gate_rejects_small_range() {
    // 3 × user 400c（各 100t），retain=150 → cutoff=1，折叠区间仅 100t。
    let messages = vec![user_msg(400), user_msg(400), user_msg(400)];
    // 低于下限 → 拒绝。
    assert_eq!(select_fold_range(&messages, 0, 150, 500), None);
    // 恰达下限（不小于）→ 放行。
    assert_eq!(select_fold_range(&messages, 0, 150, 100), Some(1));
}

#[test]
fn pins_last_user_when_folded_before_boundary() {
    let messages = vec![AgentMessage::user_text("旧任务"), AgentMessage::user_text("新任务")];
    // 两条 user 均已折入（boundary=2）→ pin 最后一条。
    assert_eq!(pinned_user_text(&messages, 2), Some("新任务".into()));
    // 活跃请求（index 1）未被折叠 → 不 pin。
    assert_eq!(pinned_user_text(&messages, 1), None);
}

#[test]
fn pinned_user_skips_meta_messages() {
    let messages =
        vec![AgentMessage::user_text("真任务"), AgentMessage::user_meta_text("引擎注入")];
    // 最后一条非 meta user（index 0）已折入 → pin 真任务而非注入消息。
    assert_eq!(pinned_user_text(&messages, 2), Some("真任务".into()));
}

#[test]
fn pinned_user_joins_text_blocks_with_newline() {
    let messages = vec![AgentMessage::User(UserMessage {
        content: vec![
            InputContentBlock::Text { text: "第一段".into() },
            InputContentBlock::Text { text: "第二段".into() },
        ],
        meta: false,
        queue_id: None,
    })];
    assert_eq!(pinned_user_text(&messages, 1), Some("第一段\n第二段".into()));
}

#[test]
fn pinned_user_absent_or_textless_returns_none() {
    // 无 user 消息。
    let no_user = vec![AgentMessage::Assistant(AssistantMessage::text("test", "回答"))];
    assert_eq!(pinned_user_text(&no_user, 1), None);
    // 最后 user 只有非文本块（图片）→ 无文本可 pin。
    let image_only = vec![AgentMessage::User(UserMessage {
        content: vec![InputContentBlock::Image { image_url: "data:image/png;base64,QQ".into() }],
        meta: false,
        queue_id: None,
    })];
    assert_eq!(pinned_user_text(&image_only, 1), None);
}

#[test]
fn adjust_passes_through_text_boundary() {
    let messages = vec![
        user_msg(400),
        AgentMessage::Assistant(AssistantMessage::text("test", "hi")),
        user_msg(400),
    ];
    assert_eq!(adjust_index_to_preserve_api_invariants(&messages, 0), 0);
    assert_eq!(adjust_index_to_preserve_api_invariants(&messages, 1), 1);
    assert_eq!(adjust_index_to_preserve_api_invariants(&messages, 2), 2);
}

#[test]
fn adjust_skips_orphaned_tool_results() {
    // 起点 2/3 落在孤儿 tool_result（其 tool_use 在折叠前缀内）→ 越过连续段至 4。
    let messages = vec![
        user_msg(400),
        assistant_tool_use("c1", 0),
        tr_msg("c1", 200),
        tr_msg("c2", 200),
        user_msg(400),
    ];
    assert_eq!(adjust_index_to_preserve_api_invariants(&messages, 2), 4);
    assert_eq!(adjust_index_to_preserve_api_invariants(&messages, 3), 4);
}

#[test]
fn adjust_advances_past_complete_tool_use_group() {
    // 起点 1 = 带 tool_use 的 assistant → 越过 assistant + 连续 tool_result 至 4。
    let messages = vec![
        user_msg(400),
        assistant_tool_use("c1", 0),
        tr_msg("c1", 200),
        tr_msg("c2", 200),
        AgentMessage::Assistant(AssistantMessage::text("test", "done")),
        user_msg(400),
    ];
    assert_eq!(adjust_index_to_preserve_api_invariants(&messages, 1), 4);
}
