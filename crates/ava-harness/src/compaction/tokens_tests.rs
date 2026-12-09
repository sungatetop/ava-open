//! `tokens` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 消息级定价测试随实现迁移至 `crate::meter::pricing`；
//! 本文件只覆盖窗口 / 阈值派生与 usage 锚点式请求规模估算。

use super::*;
use crate::message::AssistantMessage;
use ava_providers::types::Usage;

#[test]
fn effective_input_window_deducts_output_reserve() {
    // 未收录模型回退默认输出上限 20K：200_000 − 20_000 = 180_000。
    assert_eq!(effective_input_window(200_000, "any-model"), 180_000);
    // 表内输出上限低于 20K → 全额预留（64K/16K：触发后恰余一轮输出空间）。
    assert_eq!(
        effective_input_window(64_000, "deepseek:deepseek-v4-flash"),
        48_000
    );
    // 表内输出上限高于 20K → 封顶 20K（1M/128K）。
    assert_eq!(
        effective_input_window(1_000_000, "gemini:gemini-2.5-pro"),
        980_000
    );
    // 极小窗口饱和回退 0，不 panic。
    assert_eq!(effective_input_window(10, "any-model"), 0);
}

#[test]
fn context_window_falls_back_to_default_on_unknown_model() {
    assert_eq!(get_context_window("some-random-model"), DEFAULT_CONTEXT_WINDOW);
}

#[test]
fn context_window_from_providers_table() {
    assert_eq!(get_context_window("openai:gpt-5.5"), 400_000);
}

#[test]
fn auto_compact_threshold_is_effective_window_minus_buffer() {
    // 预算不变量（死锁修复）：200_000 − 20_000（输出预留）= 180_000，再扣
    // max(AUTOCOMPACT_BUFFER 13_000, 摘要 headroom 16_384) = 163_616。
    assert_eq!(get_auto_compact_threshold("any-model"), 163_616);
    assert_eq!(auto_compact_threshold_for_window(400_000), 383_616);
    assert_eq!(auto_compact_threshold_for_window(131_072), 114_688);
    // 小窗口饱和回退 0（saturating_sub）。
    assert_eq!(auto_compact_threshold_for_window(10), 0);
}

#[test]
fn summary_headroom_covers_summary_output_and_estimate_slack() {
    // 阈值扣减必须覆盖摘要请求的输出预算 + 估算余量，否则触发压缩时
    // 「影子区间重放 + 摘要输出」可越窗（实测 253,953 + 8,192 > 262,144）。
    assert_eq!(
        SUMMARY_HEADROOM_TOKENS,
        SUMMARY_OUTPUT_TOKENS + SUMMARY_REQUEST_SAFETY_TOKENS
    );
}

#[test]
fn effective_threshold_clamps_config_down_only() {
    // 显式配置低于派生值 → 取配置。
    assert_eq!(effective_threshold(Some(50_000), "any-model"), 50_000);
    // 显式配置高于派生值 → 只下调，取派生值。
    assert_eq!(effective_threshold(Some(999_999), "any-model"), 163_616);
    // 未配置 → 派生值。
    assert_eq!(effective_threshold(None, "any-model"), 163_616);
}

#[test]
fn resolve_input_window_passes_override_through() {
    // 自愈写入的覆盖是输入侧真值，直通不扣预留。
    assert_eq!(resolve_input_window(Some(123_456), "any-model"), 123_456);
    // 0 视为未设置。
    assert_eq!(resolve_input_window(Some(0), "any-model"), 180_000);
    // 无覆盖 → 标称 − 输出预留。
    assert_eq!(resolve_input_window(None, "any-model"), 180_000);
}

#[test]
fn explicit_reserve_skips_model_clamp() {
    // dsh 对齐：预留 = 实际请求 max_tokens，不按模型钳 20K。
    // 生产事故样例：256_000 − 131_072 = 124_928（账本此前按 20K 预留得 236_000）。
    assert_eq!(effective_input_window_with(256_000, 131_072), 124_928);
    assert_eq!(resolve_input_window_with(None, "any-model", Some(131_072)), 68_928);
    // None 回退旧口径（min(模型输出上限, 20K)）。
    assert_eq!(resolve_input_window_with(None, "any-model", None), 180_000);
    // 覆盖直通不受预留影响。
    assert_eq!(
        resolve_input_window_with(Some(100_000), "any-model", Some(131_072)),
        100_000
    );
}

#[test]
fn used_percent_rounds_and_clamps() {
    // 四舍五入（对齐 cc Math.round）：50.5 → 51（截断旧口径为 50）。
    assert_eq!(context_used_percent(101, 200), 51);
    assert_eq!(context_used_percent(100, 200), 50);
    // 溢出封顶 100%（cc clamp[0,100]，不渲染 >100）。
    assert_eq!(context_used_percent(300_000, 200_000), 100);
    // 零占用 / 零分母。
    assert_eq!(context_used_percent(0, 200_000), 0);
    assert_eq!(context_used_percent(100, 0), 0);
}

#[test]
fn context_tokens_skips_errored_anchor() {
    // Error/Aborted 响应的 usage 无效（对齐 pi getAssistantUsage），不作锚点
    // → 回退 overhead + 全量本地估算。
    let mut errored = AssistantMessage::text("m", "失败");
    errored.stop_reason = StopReason::Error;
    errored.usage = Usage { input_tokens: 999_999, output_tokens: 0, cache_read: 0, cache_write: 0 };
    let view = vec![AgentMessage::Assistant(errored), AgentMessage::user_text("1234")];
    // 本地兜底口径含 errored 消息自身内容 "失败"（2 CJK）+ user（1）。
    assert_eq!(estimate_context_tokens(&view, 0, 100), 100 + 2 + 1);
}

#[test]
fn context_tokens_anchor_uses_usage_plus_trailing() {
    // 锚点 = prompt 侧实测（input+cache）+ output + trailing 估算。
    let mut anchor = AssistantMessage::text("m", "回答");
    anchor.usage = Usage {
        input_tokens: 1_000,
        output_tokens: 50,
        cache_read: 200,
        cache_write: 0,
    };
    let view = vec![
        AgentMessage::user_text("任务"),
        AgentMessage::Assistant(anchor),
        AgentMessage::user_text("跟进"), // trailing：2 CJK × 1.25 = 2
    ];
    // anchor = input 1000 + cache_read 200 + output 50；+ trailing 2。
    assert_eq!(estimate_context_tokens(&view, 0, 999), 1_000 + 200 + 50 + 2);
}

#[test]
fn context_tokens_ignores_anchor_below_range() {
    // anchor_from 排除边界前残留的旧口径 Assistant → 本地兜底口径。
    let mut stale = AssistantMessage::text("m", "旧");
    stale.usage = Usage { input_tokens: 999_999, output_tokens: 0, cache_read: 0, cache_write: 0 };
    let view = vec![AgentMessage::Assistant(stale), AgentMessage::user_text("1234")];
    // 本地兜底口径 = overhead + 全量估算（含 stale 消息自身 "旧" = 1 CJK = 1）。
    assert_eq!(estimate_context_tokens(&view, 1, 100), 100 + 1 + 1);
}

#[test]
fn context_tokens_falls_back_without_usage() {
    // 全零 usage 的 Assistant 不是锚点 → overhead + 全量本地估算。
    let zero = AssistantMessage::text("m", "hi");
    let view = vec![AgentMessage::user_text("1234"), AgentMessage::Assistant(zero)];
    assert_eq!(estimate_context_tokens(&view, 0, 7), 7 + 1);
}

#[test]
fn context_tokens_prefers_latest_anchor() {
    // 有多个带 usage 的 Assistant 时取最靠后的（最后一个响应）。
    let make = |out: u32, input: u32| {
        let mut a = AssistantMessage::text("m", "x");
        a.usage = Usage { input_tokens: input, output_tokens: out, cache_read: 0, cache_write: 0 };
        AgentMessage::Assistant(a)
    };
    let view = vec![make(1, 100), make(2, 200)];
    assert_eq!(estimate_context_tokens(&view, 0, 999), 200 + 2);
}
