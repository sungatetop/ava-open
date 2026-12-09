//! `reactive` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn is_prompt_too_long_error_detected() {
    assert!(is_prompt_too_long_error("prompt_too_long"));
    assert!(is_prompt_too_long_error("prompt too long error"));
    assert!(!is_prompt_too_long_error("other error"));
    assert!(!is_prompt_too_long_error(""));
}

#[test]
fn matches_real_provider_error_variants() {
    // OpenAI / vLLM / 48/v1 网关实测报错（原实现漏匹配，导致反应式压缩未触发）。
    let vllm = "provider error: provider 返回错误 (HTTP 400): This model's maximum context \
                length is 256000 tokens. However, you requested 0 output tokens and your \
                prompt contains at least 256001 input tokens, for a total of at least \
                256001 tokens. Please reduce the length of the input prompt or the number \
                of requested output tokens. (parameter=input_tokens, value=256001)";
    assert!(is_prompt_too_long_error(vllm));
    // Anthropic 变体（"prompt is too long" 含插入词 is）。
    assert!(is_prompt_too_long_error("prompt is too long: 210000 tokens > 200000 maximum"));
    // Gemini 变体。
    assert!(is_prompt_too_long_error(
        "The input token count (123456) exceeds the maximum number of tokens allowed (1000000)."
    ));
    assert!(is_prompt_too_long_error("context length exceeded by 1024 tokens"));
    // 普通错误不得误报。
    assert!(!is_prompt_too_long_error("connection reset by peer"));
    assert!(!is_prompt_too_long_error("invalid api key"));
}

#[test]
fn parse_input_limit_from_real_provider_errors() {
    // OpenAI / vLLM / 48/v1 网关变体：N 为总窗口，requested=0 → 输入侧真值不变。
    let vllm = "This model's maximum context length is 256000 tokens. However, you requested \
                0 output tokens and your prompt contains at least 256001 input tokens.";
    assert_eq!(parse_input_limit_from_error(vllm, 20_000), Some(256_000));
    // 生产事故样例（2026-10-14）：requested 131072 → 输入侧真值 = 256000 − 131072。
    let incident = "This model's maximum context length is 256000 tokens. However, you requested \
                    131072 output tokens and your prompt contains at least 124929 input tokens, \
                    for a total of at least 256001 tokens. (parameter=input_tokens, value=124929)";
    assert_eq!(parse_input_limit_from_error(incident, 20_000), Some(124_928));
    // 报错未带 requested → 回退实际请求预留。
    let no_requested = "This model's maximum context length is 256000 tokens.";
    assert_eq!(parse_input_limit_from_error(no_requested, 30_000), Some(226_000));
    // Anthropic 变体：M 已是输入侧上限，直通。
    assert_eq!(
        parse_input_limit_from_error("prompt is too long: 210000 tokens > 200000 maximum", 20_000),
        Some(200_000)
    );
    // Gemini 变体：括号内上限直通。
    assert_eq!(
        parse_input_limit_from_error(
            "The input token count (123456) exceeds the maximum number of tokens allowed (1000000).",
            20_000,
        ),
        Some(1_000_000)
    );
    // 千分位容忍（无 requested，回退预留）。
    assert_eq!(
        parse_input_limit_from_error("maximum context length is 1,024,000 tokens", 24_000),
        Some(1_000_000)
    );
    // 无数字 / 非相关报错返回 None。
    assert_eq!(parse_input_limit_from_error("connection reset by peer", 20_000), None);
    assert_eq!(parse_input_limit_from_error("", 20_000), None);
}
