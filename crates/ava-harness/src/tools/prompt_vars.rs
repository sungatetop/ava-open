//! 提示词变量注册表与严格插值（对齐 dsh `system-prompt` 的 `{{var}}` 约束，
//! 设计 `docs/ava-memory/design/ava-memory-prompt-alignment-dsh.md` §3.4；不迁移其四层
//! 注册表架构，仅取约束）。
//!
//! 两点机制：
//! 1. 模板中的 `{{name}}` 必须已在 [`Vars`] 登记：名字非法、引用畸形、引用未
//!    注册变量一律在插值时返回错误（装配期 fail-fast，不留静默空串）；替换值
//!    不参与二次扫描——值内容不会成为新的插值点。
//! 2. 变量名约定 `[a-z][a-z0-9_]*`；孤立 `{{`（后方无 `}}`）视为字面量文本。

use std::collections::BTreeMap;
use std::fmt;

/// 变量名约定：小写字母开头，仅小写字母、数字、下划线。
const VARIABLE_NAME_RULE: &str = "[a-z][a-z0-9_]*";

fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        }
        _ => false,
    }
}

/// 严格插值错误（注册与装配期 fail-fast）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptVarError {
    /// 注册的变量名不满足 `{VARIABLE_NAME_RULE}`。
    InvalidName(String),
    /// 同名变量重复注册。
    Duplicate(String),
    /// 模板引用畸形：`{{` 与后方 `}}` 不构成完整简单组，或组内名字非法。
    Malformed { snippet: String },
    /// 模板引用了未注册变量；`known` 为当前已注册名单（供排查）。
    Unknown { name: String, known: Vec<String> },
}

impl fmt::Display for PromptVarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => {
                write!(f, "invalid prompt variable name \"{name}\" (must match {VARIABLE_NAME_RULE})")
            }
            Self::Duplicate(name) => write!(f, "prompt variable \"{name}\" is already registered"),
            Self::Malformed { snippet } => write!(
                f,
                "malformed prompt variable reference at \"{snippet}\u{2026}\" (references are complete simple {{{{name}}}} groups with names matching {VARIABLE_NAME_RULE})"
            ),
            Self::Unknown { name, known } => {
                let known = if known.is_empty() {
                    "(none)".to_string()
                } else {
                    known.join(", ")
                };
                write!(f, "unknown prompt variable \"{{{{{name}}}}}\"; registered variables: {known}")
            }
        }
    }
}

impl std::error::Error for PromptVarError {}

/// 提示词变量注册表：名字到字符串值的一对一映射（值须为系统派生事实，
/// 用户内容走 reminder 通道，不进 system prompt）。
#[derive(Debug, Clone, Default)]
pub struct Vars {
    entries: BTreeMap<String, String>,
}

impl Vars {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册变量：名字校验 + 拒绝同名重复注册。
    pub fn set(&mut self, name: &str, value: impl Into<String>) -> Result<(), PromptVarError> {
        if !is_valid_name(name) {
            return Err(PromptVarError::InvalidName(name.to_string()));
        }
        if self.entries.contains_key(name) {
            return Err(PromptVarError::Duplicate(name.to_string()));
        }
        self.entries.insert(name.to_string(), value.into());
        Ok(())
    }

    /// 已注册变量的值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries.get(name).map(String::as_str)
    }

    /// 已注册名单（字典序，错误信息展示用）。
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }
}

/// 严格插值：扫描 `template` 中的 `{{name}}` 引用，逐一对照注册表替换。
///
/// 语义（对齐 dsh `interpolate`）：
/// - `{{` 后方存在 `}}` 但不构成完整简单组（组内含花括号 / 名字非法 / 空名）
///   → [`PromptVarError::Malformed`]；
/// - 引用未注册变量 → [`PromptVarError::Unknown`]（附已注册名单）；
/// - 孤立 `{{`（后方无任何 `}}`）→ 字面量文本保留；
/// - 替换值原样拼接，不参与二次扫描。
pub fn interpolate(template: &str, vars: &Vars) -> Result<String, PromptVarError> {
    let mut result = String::with_capacity(template.len());
    let mut consumed = 0usize;
    while let Some(idx) = template[consumed..].find("{{") {
        let open = consumed + idx;
        let after = &template[open + 2..];
        // 完整简单组：首个 `}}` 且组内不含花括号。
        let group = after.find("}}").and_then(|close| {
            let inner = &after[..close];
            (!inner.contains('{') && !inner.contains('}')).then_some(close)
        });
        match group {
            Some(close) => {
                let name = &after[..close];
                if !is_valid_name(name) {
                    return Err(PromptVarError::Malformed {
                        snippet: snippet_at(template, open),
                    });
                }
                let Some(value) = vars.get(name) else {
                    return Err(PromptVarError::Unknown {
                        name: name.to_string(),
                        known: vars.names().map(str::to_string).collect(),
                    });
                };
                result.push_str(&template[consumed..open]);
                result.push_str(value);
                consumed = open + 2 + close + 2;
            }
            None => {
                if after.contains("}}") {
                    return Err(PromptVarError::Malformed {
                        snippet: snippet_at(template, open),
                    });
                }
                // 孤立 `{{`：字面量保留，从其后继续扫描。
                result.push_str(&template[consumed..open + 2]);
                consumed = open + 2;
            }
        }
    }
    result.push_str(&template[consumed..]);
    Ok(result)
}

/// 错误信息中的引用片段（自 `{{` 起最多 16 字符）。
fn snippet_at(template: &str, open: usize) -> String {
    template[open..].chars().take(16).collect()
}

#[cfg(test)]
#[path = "prompt_vars_tests.rs"]
mod tests;
