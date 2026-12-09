//! 生成策略。

use crate::config::get_skill_learning_config;
use crate::types::{Instinct, InstinctDomain, SkillLearningScope};

pub const MAX_SKILL_NAME_LENGTH: usize = 64;

fn domain_prefix(domain: InstinctDomain) -> &'static str {
    match domain {
        InstinctDomain::Workflow => "workflow",
        InstinctDomain::Testing => "testing",
        InstinctDomain::Debugging => "debugging",
        InstinctDomain::CodeStyle => "style",
        InstinctDomain::Security => "security",
        InstinctDomain::Git => "git",
        InstinctDomain::Project => "project",
    }
}

const GENERIC_NAMES: &[&str] = &[
    "learned-skill",
    "better-skill",
    "new-skill",
    "project-skill",
    "workflow-skill",
];

const STOP_WORDS: &[&str] = &[
    "when", "with", "this", "that", "user", "project", "prefer", "avoid", "use", "using", "the",
    "and", "for",
];

/// 平均置信度是否达到生成阈值。
pub fn should_generate_skill_from_instincts(instincts: &[Instinct]) -> bool {
    if instincts.is_empty() {
        return false;
    }
    let avg = average_confidence(instincts);
    avg >= get_skill_learning_config().min_confidence
}

/// 构建学习 skill 名。
pub fn build_learned_skill_name(instincts: &[Instinct]) -> String {
    let domain = instincts
        .first()
        .map(|i| i.domain)
        .unwrap_or(InstinctDomain::Project);
    let prefix = domain_prefix(domain);
    let mut words: Vec<String> = Vec::new();
    for instinct in instincts {
        for token in format!("{} {}", instinct.trigger, instinct.action)
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
        {
            if is_useful_name_word(token) && !words.contains(&token.to_string()) {
                words.push(token.to_string());
            }
            if words.len() >= 5 {
                break;
            }
        }
        if words.len() >= 5 {
            break;
        }
    }
    let name = normalize_skill_name(&format!("{prefix}-{}", words.join("-")));
    if words.is_empty() || is_generic_skill_name(&name) {
        format!("{prefix}-learned-pattern")
    } else {
        name
    }
}

/// 规范化 skill 名。
pub fn normalize_skill_name(value: &str) -> String {
    let normalized: String = value
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(MAX_SKILL_NAME_LENGTH)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    if normalized.is_empty() {
        "learned-skill".to_string()
    } else {
        normalized
    }
}

/// 是否合法学习 skill 名。
pub fn is_valid_learned_skill_name(value: &str) -> bool {
    value == normalize_skill_name(value)
        && !value.is_empty()
        && value.len() <= MAX_SKILL_NAME_LENGTH
        && !is_generic_skill_name(value)
}

/// 是否泛化名。
pub fn is_generic_skill_name(value: &str) -> bool {
    GENERIC_NAMES.contains(&value)
}

/// 默认 scope 决策。
pub fn decide_default_scope(instincts: &[Instinct]) -> SkillLearningScope {
    if instincts.is_empty() {
        return SkillLearningScope::Project;
    }
    let global_friendly = instincts.iter().all(|i| {
        matches!(
            i.domain,
            InstinctDomain::Security | InstinctDomain::Git | InstinctDomain::Workflow
        )
    });
    if global_friendly && instincts.len() >= 2 {
        SkillLearningScope::Global
    } else {
        SkillLearningScope::Project
    }
}

fn average_confidence(instincts: &[Instinct]) -> f64 {
    instincts.iter().map(|i| i.confidence).sum::<f64>() / instincts.len() as f64
}

fn is_useful_name_word(word: &str) -> bool {
    word.len() > 2 && !STOP_WORDS.contains(&word)
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
