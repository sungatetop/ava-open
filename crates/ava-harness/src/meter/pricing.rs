//! Shadow price 定价（阶段 A）：从 ava-server `compaction/tokens` 迁移的
//! 启发式估算，集中到 meter——账本定价与旧门控估算同源，确保对账可比。
//!
//! 定价口径（宁高估勿低估）：
//! - 文本：ASCII chars/4、CJK 1.25 token/字（[`estimate_text_classified`]）；
//! - JSON：ASCII 3:1（结构 token 密度高于普通文本）；
//! - tool_result：`max(chars/2, 分类 4:1)`（ASCII 密集内容保守口径）；
//! - 图片：`max(视觉封顶 2048, bytes/4)`——2026-10-11 事故的根本防御：图片
//!   按文本计费口径定价，账本投影不依赖网关上报是否失真；
//! - overhead：系统提示 + 工具定义 JSON 字节/4。

use crate::message::AgentMessage;
use crate::tools::IMAGE_TOKEN_ESTIMATE;
use ava_providers::{ContentBlock, InputContentBlock};

/// 估算固定开销（系统提示 + 工具定义 JSON 字节）的近似 token。
///
/// 简化字节/4 口径（精确口径偏差见设计 §9）。
pub fn estimate_overhead(system_prompt: &str, tools_json_bytes: usize) -> u32 {
    (system_prompt.len() + tools_json_bytes) as u32 / 4
}

/// 估算文本的近似 token：ASCII 字符 4:1，非 ASCII（CJK 等宽字符）1.25 token/字。
///
/// 旧「字节/4」口径对中文系统性低估（UTF-8 3 字节/字 → 0.75 token/字，真实
/// tokenizer ≈1.0~1.5），中文密集会话会一直绕过压缩门控直至请求超限；对齐
/// claude-code/openclaw 的字符级保守估算（宁高估勿低估，1.25 取真实区间中值）。
pub fn estimate_text_tokens(text: &str) -> u32 {
    estimate_text_classified(text, 4)
}

/// JSON 序列化文本口径：ASCII 3:1（对齐 openclaw `JSON_PAYLOAD_CHARS_PER_TOKEN`，
/// JSON 转义/结构 token 密度高于普通文本），CJK 仍 1.25 token/字。
pub fn estimate_json_text_tokens(text: &str) -> u32 {
    estimate_text_classified(text, 3)
}

/// [`estimate_text_tokens`] 的除数参数化内部形态。
pub fn estimate_text_classified(text: &str, ascii_per_token: u32) -> u32 {
    let (ascii, wide) =
        text.chars().fold((0usize, 0usize), |(a, w), c| if c.is_ascii() { (a + 1, w) } else { (a, w + 1) });
    (ascii / ascii_per_token as usize) as u32 + (wide * 5 / 4) as u32
}

/// 工具结果文本口径：`max(字符数/2, 字符分类 4:1)`。
///
/// 对齐 openclaw `TOOL_RESULT_CHARS_PER_TOKEN = 2`：tool_result 是 ASCII 密集
/// 内容（JSON/代码/base64，真实密度 ≈2.5~3.5 chars/token）的主力载体，统一 4:1
/// 会低估 30-40%；CJK 密集时字符分类口径（1.25 token/字）更大，取 max 与
/// openclaw 的保守取大语义同构。
pub fn estimate_tool_result_tokens(text: &str) -> u32 {
    (text.chars().count() as u32 / 2).max(estimate_text_classified(text, 4))
}

/// 单图 token 估算，按图片载体分口径（ADR-016 D5）：
///
/// - data URL 原件：`max(视觉封顶, 字节/4)`——2026-10-11 事故防御：base64
///   经不支持视觉（或剥离视觉块）的网关按**文本**计费，实测 165KB/220KB 两个
///   ViewImage 结果即击穿 256K 窗口，字节/4 与视觉封顶取大、宁高估勿低估；
/// - 引用式图片（file:// 等非 data URL）：按视觉封顶 [`IMAGE_TOKEN_ESTIMATE`]
///   估——原件字节与请求无关（引用每请求经 image_budget 投影，产物 ≤1MB /
///   1.15MP，视觉计费封顶），按路径字节估反而失真。
pub fn image_estimate_tokens(image_url: &str) -> u32 {
    if image_url.starts_with("data:") {
        IMAGE_TOKEN_ESTIMATE.max((image_url.len() as u32) / 4)
    } else {
        IMAGE_TOKEN_ESTIMATE
    }
}

/// 估算一条 Agent 消息内容的近似 token（字符分类口径，见 [`estimate_text_tokens`]）。
///
/// 图片块按 [`image_estimate_tokens`] 估算（视觉封顶与 data URL 字节/4 取大）。
/// `Custom` 消息为应用私有（UI-only），`convert_to_llm` 同样过滤，估算为 0。
pub fn approx_message_tokens(msg: &AgentMessage) -> u32 {
    let mut tokens = 0u32;
    let mut image_tokens = 0u32;
    match msg {
        AgentMessage::User(u) => {
            for b in &u.content {
                match b {
                    InputContentBlock::Text { text } => tokens += estimate_text_tokens(text),
                    InputContentBlock::Thinking { thinking } => {
                        tokens += estimate_text_tokens(thinking);
                    }
                    InputContentBlock::Image { image_url } => {
                        image_tokens += image_estimate_tokens(image_url);
                    }
                    InputContentBlock::Video { video_url } => {
                        tokens += estimate_text_tokens(video_url);
                    }
                    InputContentBlock::File { name, file_data } => {
                        tokens += estimate_text_tokens(name) + estimate_text_tokens(file_data);
                    }
                    InputContentBlock::ToolUse { name, input, .. } => {
                        tokens += estimate_text_tokens(name)
                            + estimate_json_text_tokens(&input.to_string());
                    }
                    InputContentBlock::ToolResult(tr) => {
                        tokens += estimate_tool_result_tokens(&tr.content);
                        image_tokens += tr.images.iter().map(|u| image_estimate_tokens(u)).sum::<u32>();
                    }
                }
            }
        }
        AgentMessage::Assistant(a) => {
            for b in &a.content {
                match b {
                    ContentBlock::Text { text } => tokens += estimate_text_tokens(text),
                    ContentBlock::Thinking { thinking } => {
                        tokens += estimate_text_tokens(thinking);
                    }
                    ContentBlock::Image { image_url } => {
                        image_tokens += image_estimate_tokens(image_url);
                    }
                    ContentBlock::ToolUse { name, input, .. } => {
                        tokens += estimate_text_tokens(name)
                            + estimate_json_text_tokens(&input.to_string());
                    }
                }
            }
        }
        AgentMessage::ToolResult(tr) => {
            for b in &tr.content {
                match b {
                    ContentBlock::Text { text } => tokens += estimate_tool_result_tokens(text),
                    ContentBlock::Thinking { thinking } => {
                        tokens += estimate_text_tokens(thinking);
                    }
                    ContentBlock::Image { image_url } => {
                        image_tokens += image_estimate_tokens(image_url);
                    }
                    ContentBlock::ToolUse { name, input, .. } => {
                        tokens +=
                            estimate_text_tokens(name) + estimate_text_tokens(&input.to_string());
                    }
                }
            }
        }
        // `#[non_exhaustive]` 外部枚举需通配分支；Custom 不进模型视图。
        _ => {}
    }
    tokens + image_tokens
}

/// 估算一组消息内容的近似 token 总和。
pub fn approx_messages_tokens(messages: &[AgentMessage]) -> u32 {
    messages.iter().map(approx_message_tokens).sum()
}

#[cfg(test)]
#[path = "pricing_tests.rs"]
mod tests;
