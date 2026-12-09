//! 技能选择 — 显式/隐式提及解析。
//!
//! - 显式：用户输入含 `$skill-name` 时识别为一次显式技能提及。
//! - 隐式：模型调用 shell 命令运行技能脚本 / 读取技能文档时识别（预留）。

/// 一次技能提及。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMention {
    /// 技能名（`$skill-name` 中的 `skill-name`）。
    pub name: String,
    /// 提及类型。
    pub kind: MentionKind,
}

/// 提及类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MentionKind {
    /// 显式 `$skill-name` 提及。
    Explicit,
    /// 隐式（shell 命令 / 文档读取）触发。
    Implicit,
}

/// 从用户输入解析显式 `$skill-name` 提及。
///
/// 匹配 `$` 后跟一个技能名：字母数字、`-`、`_`、`.` 组成；若 `$` 后不是合法技能名
/// （如 `$5`、`$var`），跳过避免误报。返回按出现顺序去重后的提及列表。
pub fn collect_explicit_skill_mentions(input: &str) -> Vec<SkillMention> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_' | b'.'))
            {
                j += 1;
            }
            if j > start {
                let name = &input[start..j];
                // 技能名约定含 `-`/`_`/`.`（如 `$skill-name`、`$my_skill.v2`），
                // 纯字母变量（`$var`、`$foo`）与纯数字（`$5`）不算技能提及，避免误报。
                let has_sep = name.contains('-') || name.contains('_') || name.contains('.');
                let is_valid = has_sep && !name.chars().all(|c| c.is_ascii_digit());
                if is_valid && seen.insert(name.to_string()) {
                    out.push(SkillMention {
                        name: name.to_string(),
                        kind: MentionKind::Explicit,
                    });
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// 从 shell 命令隐式检测技能调用。
///
/// 当前启发式：命令路径包含 `skills/<name>` 或 `SKILL.md` 读取时，识别为一次
/// 隐式技能提及。返回 `None` 表示未检测到。
pub fn detect_implicit_skill_invocation(cmd: &str) -> Option<SkillMention> {
    let lower = cmd.to_ascii_lowercase();
    // `skills/<name>` 形态：取 `<name>` 段。
    if let Some(idx) = lower.find("skills/") {
        let rest = &cmd[idx + "skills/".len()..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
            .collect();
        let name = name.split('/').next().unwrap_or("").to_string();
        if !name.is_empty() {
            return Some(SkillMention { name, kind: MentionKind::Implicit });
        }
    }
    // 读取某个 SKILL.md：取父目录名作为技能名。
    if lower.contains("skill.md") {
        let dir = std::path::Path::new(cmd)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string());
        if let Some(name) = dir {
            if !name.is_empty() {
                return Some(SkillMention { name, kind: MentionKind::Implicit });
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "selection_tests.rs"]
mod tests;
