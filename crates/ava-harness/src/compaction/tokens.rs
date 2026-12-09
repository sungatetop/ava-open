//! Token 估算与上下文窗口 / 压缩阈值派生。
//!
//! 内容：上下文窗口 / 压缩阈值公式、usage 锚点式请求规模估算。
//! 消息级 shadow price 定价（字符分类 / 图片 / overhead 启发式）已在
//! [`crate::meter`]（账本与门控同源），本模块经 re-export 透出。
//! 窗口来源优先级：显式覆盖（reactive 自愈写入的输入侧真值，直通不打折）>
//! `ava_providers::capabilities` 静态表（标称窗口）> 默认 200K（标称）。
//! 输入窗口 = 标称 − min(模型输出上限, 20K)（显式输出预留，对齐 cc
//! `effectiveContextWindow`，不做比例折扣）。

use crate::message::{AgentMessage, StopReason};

// 消息级定价启发式：实现与测试均在 [`crate::meter`]（不变量贴近所属代码），
// 此处 re-export 保持既有调用点（estimate_context_tokens / 压缩各级）不动。
pub use crate::meter::{
    approx_message_tokens, approx_messages_tokens, estimate_overhead, image_estimate_tokens,
    IMAGE_TOKEN_ESTIMATE,
};

/// 默认上下文窗口大小（200K tokens），仅作为能力表命中失败的兜底。
pub const DEFAULT_CONTEXT_WINDOW: u32 = 200_000;

/// 输出预留上限（对齐 cc `MAX_OUTPUT_TOKENS_FOR_SUMMARY`，基于压缩摘要输出
/// p99.99 ≈ 17,387 tokens 取整）：与模型实际输出上限取小。
pub const MAX_OUTPUT_RESERVE_TOKENS: u32 = 20_000;

/// 标称窗口 → 可用输入窗口：标称 − 输出预留（显式扣减，见 `output_reserve`）。
///
/// 注意：错误自愈写入的窗口覆盖已是供应商输入侧真值，调用方直通、不经本函数扣减
/// （见 [`resolve_input_window`]）。
pub fn effective_input_window(nominal_window: u32, model: &str) -> u32 {
    nominal_window.saturating_sub(output_reserve(model))
}

/// 显式预留版 [`effective_input_window`]：预留由调用方给定时不再按模型钳制
/// （对齐 dsh compaction-basic——token 预算一律排除**实际请求**的输出预留，
/// 而非摘要校准的钳制值；请求侧 `max_tokens` 全额透传时门控必须同额扣减）。
pub fn effective_input_window_with(nominal_window: u32, output_reserve: u32) -> u32 {
    nominal_window.saturating_sub(output_reserve)
}

/// 返回模型对应的标称上下文窗口（providers 静态表优先，未命中回退默认值）。
pub fn get_context_window(model: &str) -> u32 {
    let (input, _) = ava_providers::capabilities::context_windows_for(model);
    if input > 0 {
        return input;
    }
    DEFAULT_CONTEXT_WINDOW
}

/// 输出预留：min(模型输出上限, [`MAX_OUTPUT_RESERVE_TOKENS`])。
///
/// 对齐 cc `getEffectiveContextWindowSize` 的显式输出预留：门控点之后须为一轮
/// 模型输出留出空间。旧「×95% 比例折扣」在小窗口大输出模型上预留不足
/// （64K 窗口/16K 输出仅预留 3.2K，触发后剩余空间不足一轮输出）。
pub fn output_reserve(model: &str) -> u32 {
    let (_, output) = ava_providers::capabilities::context_windows_for(model);
    output.min(MAX_OUTPUT_RESERVE_TOKENS)
}

/// 生效输入窗口：覆盖直通（reactive 自愈写入的已是输入侧真值）> 派生（标称 − 输出预留）。
pub fn resolve_input_window(window_override: Option<u32>, model: &str) -> u32 {
    match window_override.filter(|w| *w > 0) {
        Some(w) => w,
        None => effective_input_window(get_context_window(model), model),
    }
}

/// 显式预留版 [`resolve_input_window`]（对齐 dsh：预留 = 实际请求输出预留）。
pub fn resolve_input_window_with(
    window_override: Option<u32>,
    model: &str,
    reserve_override: Option<u32>,
) -> u32 {
    match window_override.filter(|w| *w > 0) {
        Some(w) => w,
        None => {
            let reserve = reserve_override.unwrap_or_else(|| output_reserve(model));
            effective_input_window_with(get_context_window(model), reserve)
        }
    }
}

/// UI 占比分母窗口：覆盖直通（reactive 自愈真值）> 模型标称窗口（能力表直读，
/// 不扣输出预留）。与 [`resolve_input_window`]（阈值派生用，含输出预留）
/// 分离——pill / 占用快照的分母必须是配置的真实窗口，避免「19,607 / 19,000」
/// 这类折算分母造成的观感矛盾。
pub fn context_display_window(window_override: Option<u32>, model: &str) -> u32 {
    window_override.filter(|w| *w > 0).unwrap_or_else(|| get_context_window(model))
}

/// 上下文占用百分比（对齐 cc `calculateContextPercentages`）：四舍五入 +
/// clamp[0,100]（溢出时封顶 100%，不渲染 >100 的观感矛盾）。分母为 0 时按
/// 无分母处理返回 0。占比出口（measure / sink 快照 / GetContextRemaining）
/// 一律经本函数，保证「显示 = 门控同一数」的舍入口径唯一。
pub fn context_used_percent(used: u32, window: u32) -> u32 {
    if window == 0 {
        return 0;
    }
    let percent = (f64::from(used) / f64::from(window)) * 100.0;
    percent.round().clamp(0.0, 100.0) as u32
}

/// 自动压缩阈值缓冲（cc `AUTOCOMPACT_BUFFER_TOKENS`）：阈值 = 输入窗口 − 13_000。
pub const AUTOCOMPACT_BUFFER_TOKENS: u32 = 13_000;

/// 摘要辅助调用的输出预算（`ProviderSummarizer` 默认 `max_output_tokens`）。
pub const SUMMARY_OUTPUT_TOKENS: u32 = 8_192;

/// 摘要请求安全余量：字符启发式估算偏差 + 指令文本 + 协议开销。
pub const SUMMARY_REQUEST_SAFETY_TOKENS: u32 = 8_192;

/// 摘要 headroom：输出预算 + 安全余量。压缩阈值必须扣减它（预算不变量），
/// 否则触发压缩时的影子区间 + 摘要输出可越窗——摘要请求自身 HTTP 400，
/// 越需要压缩越压不动（实测 253,953 input + 8,192 output > 262,144）。
pub const SUMMARY_HEADROOM_TOKENS: u32 = SUMMARY_OUTPUT_TOKENS + SUMMARY_REQUEST_SAFETY_TOKENS;

/// 手动压缩余量告警缓冲（cc `MANUAL_COMPACT_BUFFER_TOKENS`）：手动压缩后 post
/// 超 `输入窗口 − 3_000` 时 warn（只提醒不拒绝——压缩历史已尽，无更小可折）。
pub const MANUAL_COMPACT_BUFFER_TOKENS: u32 = 3_000;

/// 在给定输入窗口下的自动压缩阈值（窗口 − max(buffer, 摘要 headroom)）。
///
/// cc 语义：effectiveWindow = modelWindow − min(模型输出上限, summaryReserve)
/// （ava 现为同构的显式输出预留扣减，见 [`output_reserve`]）。触发阈值 =
/// effectiveWindow − 13000。绝对扣减相比比例式（×90%）在大窗口模型上更晚触发、
/// 预留固定摘要 headroom，不随窗口膨胀放大压缩余量。
///
/// **预算不变量**（dsh 对齐，死锁修复）：触发阈值还须扣减
/// [`SUMMARY_HEADROOM_TOKENS`]——压缩触发时影子区间重放 + 摘要输出的总和
/// 必须落在窗口内，否则摘要请求自身 400（越需要压缩越压不动）。
pub fn auto_compact_threshold_for_window(input_window: u32) -> u32 {
    input_window.saturating_sub(AUTOCOMPACT_BUFFER_TOKENS.max(SUMMARY_HEADROOM_TOKENS))
}

/// 返回模型的自动压缩阈值：`窗口派生（标称 − 输出预留 − max(13_000, 摘要 headroom)）`。
pub fn get_auto_compact_threshold(model: &str) -> u32 {
    auto_compact_threshold_for_window(effective_input_window(get_context_window(model), model))
}

/// 生效压缩阈值：显式配置只下调（`min(config, 派生)`）。
pub fn effective_threshold(threshold_override: Option<u32>, model: &str) -> u32 {
    let derived = get_auto_compact_threshold(model);
    match threshold_override {
        Some(cfg) => cfg.min(derived),
        None => derived,
    }
}

/// 估算下一次 LLM 请求的上下文 token（canonical 口径，对齐 pi/claude-code）。
///
/// **usage 锚点为主、本地估算只算增量**：从 `anchor_from`（view 索引下界，
/// 由调用方按「上次门控时间序」换算，排除压缩边界前残留的旧口径 usage）向尾
/// 搜第一个带实测 usage 的 Assistant——锚点值 = 该次请求 prompt 侧实测
/// （`input + cache_read + cache_write`，已含 system/工具/全部历史）+ 其
/// `output_tokens`（下一轮成为历史）+ 其后 trailing 消息的本地估算。误差不再
/// 随会话长度累积，中文/转义密集内容的本地估算偏差被锚点稀释。
///
/// 无有效锚点（run 首轮 / 压缩刚落定 / 恢复会话）→ 回退 `overhead + 全量本地
/// 估算`；无锚点时视图本身小（首轮或刚压缩），估算偏差可被 90% 阈值余量吸收。
pub fn estimate_context_tokens(view: &[AgentMessage], anchor_from: usize, overhead_tokens: u32) -> u32 {
    for i in (anchor_from..view.len()).rev() {
        if let AgentMessage::Assistant(a) = &view[i] {
            // 对齐 pi getAssistantUsage：Error/Aborted 响应的 usage 无效（中断/
            // 失败轮的统计不代表真实 prompt 规模），不作锚点。
            if matches!(a.stop_reason, StopReason::Error | StopReason::Aborted) {
                continue;
            }
            let prompt = a.usage.context_tokens();
            if prompt > 0 {
                return prompt
                    .saturating_add(a.usage.output_tokens)
                    .saturating_add(approx_messages_tokens(&view[i + 1..]));
            }
        }
    }
    overhead_tokens.saturating_add(approx_messages_tokens(view))
}

#[cfg(test)]
#[path = "tokens_tests.rs"]
mod tests;
