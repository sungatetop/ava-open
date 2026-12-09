//! 从模型以文本形式输出的工具调用中恢复结构化调用。
//!
//! 部分 OpenAI 兼容模型（如长工具链下的 Qwen）在流式响应里不填充结构化的
//! `delta.tool_calls`，而是把调用写成文本：
//!
//! ```text
//! <function=WriteFile><parameter=path>hello.txt</parameter><parameter=content>hi</parameter></function>
//! ```
//!
//! 这里在流结束、确认没有结构化 tool_calls 时，从累积文本中恢复这些调用。

use std::sync::LazyLock;

use regex::Regex;

/// 编译静态正则；模式为编译期确定的合法正则，失败时回退为永不匹配的空正则。
fn static_regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| Regex::new(r"$^").unwrap_or_else(|_| unreachable!()))
}

/// `<function=NAME>…</function>` 块。
pub static FUNCTION_BLOCK_RE: LazyLock<Regex> = LazyLock::new(|| {
    static_regex(r"(?is)<function\s*=\s*(?P<name>[^>\s]+)\s*>(?P<body>.*?)</function\s*>")
});

/// `<parameter=KEY>VAL</parameter>` 块。
pub static PARAM_BLOCK_RE: LazyLock<Regex> = LazyLock::new(|| {
    static_regex(r"(?is)<parameter\s*=\s*(?P<key>[^>\s]+)\s*>(?P<val>.*?)</parameter\s*>")
});

/// 参数值：无空白且整体是合法 JSON 时按 JSON 解析，否则原样保留（常见：文件内容）。
pub fn coerce_param(raw: String) -> serde_json::Value {
    let s = raw.trim();
    if s.is_empty() {
        return serde_json::Value::String(raw);
    }
    if !s.chars().any(char::is_whitespace) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
            if matches!(
                v,
                serde_json::Value::Null
                    | serde_json::Value::Bool(_)
                    | serde_json::Value::Number(_)
                    | serde_json::Value::Array(_)
                    | serde_json::Value::Object(_)
            ) {
                return v;
            }
        }
    }
    serde_json::Value::String(raw)
}

#[cfg(test)]
#[path = "salvage_tests.rs"]
mod tests;

