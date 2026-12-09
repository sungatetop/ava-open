//! 会话权限规则层（工作区持久化）：[`Rule`] 泛化条目。
//!
//! 对齐 claude-code `permissionRuleParser` 语义：规则粒度从「工具名」泛化到
//! 「工具 + 内容模式」（shell 命令前缀 / 文件路径 glob），补上命令级授权的
//! 持久承载位。规则文件按工作空间存放到 `<workspace>/.ava/permission-rules.json`。

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ava_harness::tools::rules::{command_matches, glob_matches};

/// 规则行为：始终放行 / 始终拒绝（deny 优先于 allow，且优先于任何审批档位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleBehavior {
    Allow,
    Deny,
}

/// 规则内容模式：shell 命令前缀 / 文件路径 glob。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Pattern {
    /// shell 命令前缀匹配（如 `git `、`npm test`，支持尾部 `*` 通配）。
    Command(String),
    /// 文件路径 glob 匹配（如 `src/**`）。
    Path(String),
}

/// 单条权限规则：`tool` 精确匹配工具名；`pattern` 缺省为全匹配。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<Pattern>,
    pub behavior: RuleBehavior,
}

impl Rule {
    /// 工具名全匹配规则。
    pub fn tool(tool: impl Into<String>, behavior: RuleBehavior) -> Self {
        Self {
            tool: tool.into(),
            pattern: None,
            behavior,
        }
    }

    /// 按工具名 + 调用参数判定本规则是否命中（全匹配规则不看参数）。
    pub fn matches(&self, tool: &str, arguments: &Value) -> bool {
        if self.tool != tool {
            return false;
        }
        match &self.pattern {
            None => true,
            Some(Pattern::Command(prefix)) => arguments
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| command_matches(prefix, c)),
            Some(Pattern::Path(glob)) => arguments
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| glob_matches(glob, p)),
        }
    }
}

/// 自定义规则集（工作区持久化，决策层共享）：deny > allow 评估，
/// `risk_overrides` 供 Custom 档风险等级覆盖。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRuleSet {
    /// 规则条目。
    pub rules: Vec<Rule>,
    /// 风险等级覆盖：risk_level -> 是否需审批（如 "write" -> false 免审批）。
    pub risk_overrides: HashMap<String, bool>,
}

impl SessionRuleSet {
    /// 是否命中任一 deny 规则（优先于 allow 与包括 Full 在内的所有档位）。
    pub fn deny_hit(&self, tool: &str, arguments: &Value) -> bool {
        self.rules
            .iter()
            .any(|r| r.behavior == RuleBehavior::Deny && r.matches(tool, arguments))
    }

    /// 是否命中任一 allow 规则（含命令前缀 / 路径 glob 内容匹配）。
    pub fn allow_hit(&self, tool: &str, arguments: &Value) -> bool {
        self.rules
            .iter()
            .any(|r| r.behavior == RuleBehavior::Allow && r.matches(tool, arguments))
    }
}

/// 规则文件相对工作空间的路径：`<workspace>/.ava/permission-rules.json`。
const RULES_RELPATH: &str = ".ava/permission-rules.json";

/// 按工作空间读写 [`SessionRuleSet`] 的存储。
#[derive(Debug, Clone, Default)]
pub struct PermissionRuleStore {
    /// 工作空间根（规则文件落盘基准）。
    workspace_root: Option<PathBuf>,
}

impl PermissionRuleStore {
    /// 新建，绑定工作空间根。
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root: Some(workspace_root),
        }
    }

    /// 规则文件路径（未绑定工作空间时返回 `None`）。
    pub fn rules_path(&self) -> Option<PathBuf> {
        self.workspace_root.as_ref().map(|w| w.join(RULES_RELPATH))
    }

    /// 工作空间根（未绑定时 `None`）。
    pub fn workspace_root(&self) -> Option<&PathBuf> {
        self.workspace_root.as_ref()
    }

    /// 加载规则；文件缺失或解析失败返回默认空规则集（容错）。
    pub fn load(&self) -> SessionRuleSet {
        let Some(path) = self.rules_path() else {
            return SessionRuleSet::default();
        };
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// 保存规则到工作空间数据目录（自动创建 `.ava` 目录）。
    pub fn save(&self, rules: &SessionRuleSet) -> std::io::Result<()> {
        let Some(path) = self.rules_path() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no workspace root bound",
            ));
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(rules)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&path, json)
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
