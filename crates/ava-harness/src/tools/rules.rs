//! 最小权限规则引擎 — 规则匹配。
//!
//! 支持三种行为（allow / ask / deny）与三种匹配维度：
//! - 工具名精确匹配（如 `PowerShell`、`mcp__server__tool`）
//! - 命令模式匹配（`PowerShell: git *`，前缀匹配）
//! - 路径 glob 匹配（`EditFile: src/**`）
//!
//! 规则来源优先级从低到高，后者覆盖前者（多层来源的简化版）：
//! CLI 参数 < 项目 settings < 会话内 "always allow"。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 规则行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleBehavior {
    Allow,
    Ask,
    Deny,
}

/// 规则匹配维度。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleMatch {
    /// 工具名精确匹配。
    ToolName { tool: String },
    /// 命令模式匹配：`tool: pattern`（pattern 为命令前缀，如 `git *`）。
    Command { tool: String, pattern: String },
    /// 路径 glob 匹配：`tool: glob`（如 `src/**`）。
    Path { tool: String, glob: String },
}

/// 单条权限规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub behavior: RuleBehavior,
    #[serde(flatten)]
    pub matcher: RuleMatch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl PermissionRule {
    /// 从 `<behavior>:<tool>` 风格的字符串解析一条规则：
    /// `<behavior>:<tool>:<pattern>` 或 `<behavior>:<tool>:<glob>`。
    ///
    /// 例如：`allow:ReadFile`、`deny:PowerShell:rm -rf *`、`ask:EditFile:src/**`。
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if input.is_empty() {
            return None;
        }
        let (behavior_str, rest) = input.split_once(':')?;
        let behavior = match behavior_str.trim().to_lowercase().as_str() {
            "allow" => RuleBehavior::Allow,
            "ask" => RuleBehavior::Ask,
            "deny" => RuleBehavior::Deny,
            _ => return None,
        };
        let rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        // 支持 `tool:pattern` 或 `tool`（工具名匹配）。
        let matcher = if let Some((tool, pattern)) = rest.split_once(':') {
            let tool = tool.trim().to_string();
            let pattern = pattern.trim().to_string();
            // 路径 glob 判定：含 `**` 或含 `/` 且含 `*`；否则视为命令模式。
            let is_path = pattern.contains("**") || (pattern.contains('/') && pattern.contains('*'));
            if is_path {
                RuleMatch::Path { tool, glob: pattern }
            } else if pattern.is_empty() {
                RuleMatch::ToolName { tool }
            } else {
                RuleMatch::Command { tool, pattern }
            }
        } else {
            RuleMatch::ToolName { tool: rest.to_string() }
        };
        Some(Self { behavior, matcher, source: None })
    }
}

/// 命令模式匹配（前缀匹配）。
pub fn command_matches(pattern: &str, command: &str) -> bool {
    if pattern.is_empty() {
        return true;
    }
    // 支持尾部 `*` 通配（如 `git *`）。
    if let Some(prefix) = pattern.strip_suffix('*') {
        return command.starts_with(prefix.trim_end());
    }
    command.starts_with(pattern)
}

/// 简单的 glob 匹配：支持 `*`（任意非分隔符）与 `**`（任意）。
pub fn glob_matches(glob: &str, path: &str) -> bool {
    if glob == "**" {
        return true;
    }
    if glob.contains("**") {
        let parts: Vec<&str> = glob.split("**").collect();
        let mut rest = path;
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() {
                continue;
            }
            match rest.find(part) {
                Some(idx) => {
                    // 首段必须从开头匹配，末段必须到结尾。
                    if i == 0 && !rest.starts_with(part) {
                        return false;
                    }
                    if i == parts.len() - 1 && !rest[idx..].ends_with(part) {
                        return false;
                    }
                    rest = &rest[idx + part.len()..];
                }
                None => return false,
            }
        }
        return true;
    }
    // 简单 `*` glob。
    let regex_parts: Vec<String> = glob.split('*').map(regex::escape).collect();
    let pattern = format!("^{}$", regex_parts.join("[^/]*"));
    regex::Regex::new(&pattern)
        .map(|re| re.is_match(path))
        .unwrap_or(false)
}

/// 检查参数中是否包含命令（shell 工具的 command 字段）。
fn extract_command(args: &Value) -> Option<String> {
    args.get("command").and_then(Value::as_str).map(String::from)
}

/// 检查参数中是否包含路径（文件工具的 path 字段）。
fn extract_path(args: &Value) -> Option<String> {
    args.get("path").and_then(Value::as_str).map(String::from)
}

/// 规则引擎：按优先级评估一组规则。
#[derive(Debug, Clone, Default)]
pub struct RuleEngine {
    rules: Vec<PermissionRule>,
}

impl RuleEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加规则（高优先级来源后追加，覆盖先前的同名匹配）。
    pub fn add_rule(&mut self, rule: PermissionRule) {
        self.rules.push(rule);
    }

    /// 批量追加。
    pub fn add_rules<I: IntoIterator<Item = PermissionRule>>(&mut self, rules: I) {
        self.rules.extend(rules);
    }

    /// 从字符串批量解析并追加。
    pub fn add_parsed<I: IntoIterator<Item = String>>(&mut self, inputs: I) {
        for input in inputs {
            if let Some(rule) = PermissionRule::parse(&input) {
                self.rules.push(rule);
            }
        }
    }

    /// 评估一个工具调用，返回最匹配的规则行为（无匹配返回 None）。
    pub fn evaluate(&self, tool_name: &str, args: &Value) -> Option<RuleBehavior> {
        // 后添加的规则优先级更高，故逆序遍历取首个命中。
        let command = extract_command(args);
        let path = extract_path(args);
        for rule in self.rules.iter().rev() {
            let matched = match &rule.matcher {
                RuleMatch::ToolName { tool } => tool == tool_name,
                RuleMatch::Command { tool, pattern } => {
                    tool == tool_name
                        && command
                            .as_deref()
                            .map(|c| command_matches(pattern, c))
                            .unwrap_or(false)
                }
                RuleMatch::Path { tool, glob } => {
                    tool == tool_name
                        && path
                            .as_deref()
                            .map(|p| glob_matches(glob, p))
                            .unwrap_or(false)
                }
            };
            if matched {
                return Some(rule.behavior);
            }
        }
        None
    }

    /// 全部规则（供调试/持久化）。
    pub fn rules(&self) -> &[PermissionRule] {
        &self.rules
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
