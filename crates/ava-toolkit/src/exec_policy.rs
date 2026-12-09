//! 声明式执行策略。
//!
//! 将原先散落在 [`crate::shell`] 的危险命令正则黑名单 / 只读命令白名单，重构为
//! **声明式规则表**：命令在前置校验时经 [`ExecPolicy::check`] 得到三态决策
//! [`Decision`]（Allow / Prompt / Forbidden），供 `RunShell` 等执行工具在真正
//! 拉起进程前拦截危险命令。
//!
//! 规则按「首个 token（命令名）」索引，也支持整条命令行正则，实现高精度危险
//! 命令拦截。策略本身可序列化（TOML/JSON），此处先提供内置默认策略
//! [`default_policy`]，供工具直接使用。

/// 策略决策三态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 自动放行（只读 / 低风险操作）。
    Allow,
    /// 需要审批（写入 / 敏感操作），由上层权限引擎决定是否放行。
    Prompt,
    /// 禁止执行（危险命令），直接拦截。
    Forbidden,
}

/// 规则匹配模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulePattern {
    /// 命令名（首个 token）精确匹配，如 `git` / `ls`。
    Command(&'static str),
    /// 命令名（首个 token）词边界前缀匹配，`prefix` 后须为空白或命令结束。
    CommandPrefix(&'static str),
    /// 整条命令行正则匹配，用于高精度危险命令拦截。
    Regex(&'static str),
}

/// 单条策略规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// 规则名称（用于日志与审批展示）。
    pub name: &'static str,
    /// 匹配模式。
    pub pattern: RulePattern,
    /// 命中后的决策。
    pub decision: Decision,
    /// 决策理由（可空）。
    pub reason: &'static str,
}

/// 声明式执行策略：命令执行前调用 [`ExecPolicy::check`] 得到决策。
#[derive(Debug, Default)]
pub struct ExecPolicy {
    rules: Vec<Rule>,
}

impl ExecPolicy {
    /// 构建空策略（默认全部 Allow）。
    pub fn new(rules: Vec<Rule>) -> Self {
        Self { rules }
    }

    /// 追加一条规则。
    pub fn with_rule(mut self, rule: Rule) -> Self {
        self.rules.push(rule);
        self
    }

    /// 对命令 argv 执行策略检查。`argv[0]` 视为命令名。
    ///
    /// 决策优先级：`Forbidden` > `Prompt` > `Allow`。任一规则命中 `Forbidden`
    /// 立即返回；否则取命中的最高严重级（`Prompt` > `Allow`）。
    pub fn check(&self, argv: &[String]) -> Decision {
        let command = argv.first().map(String::as_str).unwrap_or("");
        let line = argv.join(" ");
        let mut decision = Decision::Allow;
        for rule in &self.rules {
            if rule_matches(&rule.pattern, command, &line) {
                match rule.decision {
                    Decision::Forbidden => return Decision::Forbidden,
                    Decision::Prompt => decision = Decision::Prompt,
                    Decision::Allow => {}
                }
            }
        }
        decision
    }

    /// 返回首个命中 `Forbidden` / `Prompt` 规则的理由，未命中返回 `None`。
    pub fn reason(&self, argv: &[String]) -> Option<(&Rule, Decision)> {
        let command = argv.first().map(String::as_str).unwrap_or("");
        let line = argv.join(" ");
        for rule in &self.rules {
            if rule_matches(&rule.pattern, command, &line)
                && !matches!(rule.decision, Decision::Allow) {
                    return Some((rule, rule.decision));
                }
        }
        None
    }
}

/// 判断规则模式是否命中。
fn rule_matches(pattern: &RulePattern, command: &str, line: &str) -> bool {
    match pattern {
        RulePattern::Command(name) => command == *name,
        RulePattern::CommandPrefix(prefix) => {
            command.starts_with(prefix)
                && command[prefix.len()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
        }
        RulePattern::Regex(pat) => regex::Regex::new(pat)
            .map(|re| re.is_match(line))
            .unwrap_or(false),
    }
}

/// 将命令字符串解析为 argv（首元素为命令名）。按空白切分并去除首尾引号；
/// 本层仅用于策略匹配，非精确 shell 分词。
pub fn argv_of(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .map(|t| t.trim_matches(['"', '\'']).to_string())
        .collect()
}

/// 危险命令模式黑名单（正则）。命中即判定为 `Forbidden`。
///
/// 与既有 [`crate::shell::DANGEROUS_PATTERNS`] 一致：识别
/// 递归删除、提权、任意代码执行管道、命令注入特征等。
const DANGEROUS_PATTERNS: &[&str] = &[
    r"(?i)\brm\s+(-[a-z]*r[a-z]*\s*)+",
    r"(?i)\bsudo\b",
    r"(?i)\bsu\s+-",
    r"(?i)\bcurl\b[^\n|;]*\|\s*(ba)?sh\b",
    r"(?i)\bwget\b[^\n|;]*\|\s*(ba)?sh\b",
    r"(?i)\bdd\s+if=\s*/dev/(zero|null)\b",
    r"(?i)\bmkfs\b",
    r"(?i)\bchmod\s+(-R\s+)?(777|a\+x)\b",
    r"(?i)\bchown\s+-R\b",
    r"(?i)\bkill\s+-9\s+(-1|\b1\b)\b",
    r"(?i)\b:\(\)\s*\{[^}]*\}\s*;\s*:\b",
    // eval 仅在「作为独立 shell 命令」（行首或 ;|& 分隔后）时禁止；作为其他
    // CLI 的子命令（如 `playwright-cli eval "document.title"`）属正常用法，
    // 全词匹配曾误拦（2026-12 实测）。
    r"(?i)(?:^|[;|&])\s*eval\b",
    r"\b`[^`]+`\b",
    r"(?i)\bpython\s+-c\b",
    r"(?i)\bperl\s+-e\b",
    r"(?i)\bnode\s+-e\b",
    r"(?i)\bshutdown\b",
    r"(?i)\breboot\b",
    r"(?i)\bpoweroff\b",
    r"(?i)\binit\s+0\b",
    r"(?i)\bsystemctl\s+(poweroff|reboot|halt)\b",
];

/// 只读命令白名单（命令名精确匹配）：命中即判定为 `Allow`（自动放行）。
const READ_ONLY_COMMANDS: &[&str] = &[
    "ls", "dir", "pwd", "cat", "type", "less", "more", "head", "tail", "grep", "rg", "find",
    "wc", "echo", "date", "whoami", "printenv", "env",
];

/// 内置默认策略：危险命令 Forbidden，只读命令 Allow，其余交权限层（Prompt）。
pub fn default_policy() -> ExecPolicy {
    let mut rules: Vec<Rule> = DANGEROUS_PATTERNS
        .iter()
        .map(|pat| Rule {
            name: "dangerous-command",
            pattern: RulePattern::Regex(pat),
            decision: Decision::Forbidden,
            reason: "matches dangerous command pattern",
        })
        .collect();
    rules.extend(READ_ONLY_COMMANDS.iter().map(|cmd| Rule {
        name: "readonly-command",
        pattern: RulePattern::Command(cmd),
        decision: Decision::Allow,
        reason: "read-only command",
    }));
    ExecPolicy::new(rules)
}

#[cfg(test)]
#[path = "exec_policy_tests.rs"]
mod tests;
