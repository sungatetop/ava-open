//! 反应式压缩辅助 — prompt_too_long 错误识别与上下文上限解析（移植）。
//!
//! 本模块仅承载错误识别与上限解析两个纯函数（含测试样例）；reactive 重试
//! 编排归 session_run 错误路径接线。
//!
//! 当模型调用因提示过长而失败时，据此判断错误类型并从报错文本中提取
//! 供应商声明的真实上下文上限，供窗口自愈校准（`set_window_override`）使用。

/// reactive 自愈窗口真值的持久化记录（`window_override` notice payload）。
///
/// sink 错误路径解析出真值窗口时随 [`Self`] 落盘（log-only 审计），会话恢复期
/// 反扫末条记录按模型键控回放 [`WindowOverrideRecord::window`]，重启后分母
/// 仍为真值（「读本会话最近一次自愈窗口」的连续性）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowOverrideRecord {
    /// 触发撞墙的模型（bare 名；恢复时与当前默认模型比对键控）。
    pub model: String,
    /// 解析出的输入侧窗口真值（token）。
    pub window: u32,
}

/// 检查错误消息是否与 prompt_too_long 相关。
///
/// 关键词匹配（大小写不敏感），用于判断 API 返回的错误是否因提示过长导致。
/// 覆盖主流供应商的报错表述变体：
/// - OpenAI / vLLM / DeepSeek：`This model's maximum context length is N tokens. ...`
///   （实测 48/v1 网关返回同款）；
/// - Anthropic：`prompt is too long: N tokens > M maximum`；
/// - Gemini：`The input token count (N) exceeds the maximum number of tokens allowed (M)`。
pub fn is_prompt_too_long_error(error_message: &str) -> bool {
    const PATTERNS: [&str; 6] = [
        "prompt_too_long",
        "prompt too long",
        "prompt is too long",
        "maximum context length",
        "context length exceeded",
        "exceeds the maximum number of tokens",
    ];
    PATTERNS.iter().any(|p| error_message.contains(p))
}

/// 从 prompt-too_long 类报错中解析**输入侧**上下文上限（token 数）。
///
/// 覆盖主流供应商的报错变体（与 [`is_prompt_too_long_error`] 同源）：
/// - OpenAI / vLLM / DeepSeek：`maximum context length is N tokens`——N 是
///   **总窗口**（输入 + 输出），须扣报错自带的 `you requested X output tokens`
///   得输入侧真值 `N − X`；报错无 X 时回退 `N − output_reserve`（实际请求
///   预留，dsh 对齐）；
/// - Anthropic：`prompt is too long: N tokens > M maximum`（M = 输入侧上限，直通）；
/// - Gemini：`... exceeds the maximum number of tokens allowed (M)`（M 直通）。
///
/// 用途：M10 reactive 接线据此自愈校准模型窗口（写入 `set_window_override`），
/// 静态表 / 默认值失准的自定义模型在第一次撞上限后即可获得正确分母与压缩阈值。
pub fn parse_input_limit_from_error(error_message: &str, output_reserve: u32) -> Option<u32> {
    // OpenAI / vLLM / DeepSeek：maximum context length is 256000 tokens
    if let Some(idx) = error_message.find("maximum context length is") {
        let rest = &error_message[idx + "maximum context length is".len()..];
        if let Some(n) = first_number(rest) {
            // N 为总窗口：优先扣报错自带的请求输出数，回退实际请求预留。
            let requested = error_message.find("requested").and_then(|r| {
                first_number(&error_message[r + "requested".len()..])
            });
            let reserve = requested.unwrap_or(output_reserve);
            return Some(n.saturating_sub(reserve));
        }
    }
    // Anthropic：prompt is too long: 210000 tokens > 200000 maximum
    if let Some(idx) = error_message.find(" tokens > ") {
        let rest = &error_message[idx + " tokens > ".len()..];
        if let Some(m) = first_number(rest) {
            return Some(m);
        }
    }
    // Gemini：exceeds the maximum number of tokens allowed (1000000)
    if let Some(idx) = error_message.find("maximum number of tokens allowed") {
        let rest = &error_message[idx + "maximum number of tokens allowed".len()..];
        if let Some(m) = first_number(rest) {
            return Some(m);
        }
    }
    None
}

/// 取片段中首个非负整数（容忍逗号千分位）。
fn first_number(s: &str) -> Option<u32> {
    let digits: String = s
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

#[cfg(test)]
#[path = "reactive_tests.rs"]
mod tests;
