//! 进化层：instinct 聚类与分类。

use std::collections::HashMap;

use crate::config::get_skill_learning_config;
use crate::generator::{generate_agent_draft, generate_skill_draft};
use crate::policy::should_generate_skill_from_instincts;
use crate::types::{
    Instinct, InstinctStatus, LearnedAgentDraft, LearnedSkillDraft, SkillLearningScope,
};

/// 进化目标类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvolutionTarget {
    Skill,
    Command,
    Agent,
}

/// 进化候选。
#[derive(Debug, Clone)]
pub struct EvolutionCandidate {
    pub target: EvolutionTarget,
    pub trigger: String,
    pub domain: String,
    pub instincts: Vec<Instinct>,
    pub average_confidence: f64,
}

/// 学习产物草稿。
#[derive(Debug, Clone)]
pub enum LearnedArtifactDraft {
    Skill(LearnedSkillDraft),
}

/// 按 domain + 归一化 trigger 聚类。
pub fn cluster_instincts(instincts: &[Instinct]) -> Vec<EvolutionCandidate> {
    let mut groups: HashMap<String, Vec<Instinct>> = HashMap::new();
    for instinct in instincts {
        if instinct.status != InstinctStatus::Active && instinct.status != InstinctStatus::Pending {
            continue;
        }
        let key = format!(
            "{}:{}",
            instinct.domain.as_str(),
            normalized_trigger(&instinct.trigger)
        );
        groups.entry(key).or_default().push(instinct.clone());
    }

    let min_cluster_size = get_skill_learning_config().min_cluster_size;
    let mut out: Vec<EvolutionCandidate> = groups
        .into_iter()
        .filter(|(_, group)| group.len() >= min_cluster_size)
        .map(|(_, group)| {
            let avg = average(&group);
            EvolutionCandidate {
                target: classify_evolution_target(&group),
                trigger: group.first().map(|i| i.trigger.clone()).unwrap_or_default(),
                domain: group.first().map(|i| i.domain.as_str().to_string()).unwrap_or_default(),
                average_confidence: (avg * 100.0).round() / 100.0,
                instincts: group,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.average_confidence
            .partial_cmp(&a.average_confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// 分类进化目标。
pub fn classify_evolution_target(instincts: &[Instinct]) -> EvolutionTarget {
    let text: String = instincts
        .iter()
        .map(|i| format!("{} {}", i.trigger, i.action))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let command_re = regex::Regex::new(r"user asks|explicitly request|command|run ")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if command_re.is_match(&text) {
        return EvolutionTarget::Command;
    }
    let agent_re = regex::Regex::new(r"debug|investigate|research|multi-step")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if instincts.len() >= 4 && agent_re.is_match(&text) {
        return EvolutionTarget::Agent;
    }
    EvolutionTarget::Skill
}

/// 生成 skill 候选。
pub fn generate_skill_candidates(
    instincts: &[Instinct],
    cwd: Option<&str>,
) -> Vec<LearnedSkillDraft> {
    cluster_instincts(instincts)
        .into_iter()
        .filter(|c| {
            c.target == EvolutionTarget::Skill
                && should_generate_skill_from_instincts(&c.instincts)
        })
        .map(|c| {
            let scope = c
                .instincts
                .first()
                .map(|i| i.scope)
                .unwrap_or(SkillLearningScope::Project);
            generate_skill_draft(&c.instincts, cwd, scope)
        })
        .collect()
}

/// 生成 agent 候选（target=agent + 置信度门控）。
pub fn generate_agent_candidates(
    instincts: &[Instinct],
    cwd: Option<&str>,
) -> Vec<LearnedAgentDraft> {
    cluster_instincts(instincts)
        .into_iter()
        .filter(|c| {
            c.target == EvolutionTarget::Agent
                && should_generate_skill_from_instincts(&c.instincts)
        })
        .map(|c| {
            let scope = c
                .instincts
                .first()
                .map(|i| i.scope)
                .unwrap_or(SkillLearningScope::Project);
            generate_agent_draft(&c.instincts, cwd, scope)
        })
        .collect()
}

/// 生成全部候选（当前仅 skill）。
pub fn generate_all_candidates(
    instincts: &[Instinct],
    cwd: Option<&str>,
) -> Vec<LearnedArtifactDraft> {
    generate_skill_candidates(instincts, cwd)
        .into_iter()
        .map(LearnedArtifactDraft::Skill)
        .collect()
}

fn average(group: &[Instinct]) -> f64 {
    group.iter().map(|i| i.confidence).sum::<f64>() / group.len() as f64
}

fn normalized_trigger(trigger: &str) -> String {
    trigger
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "evolution_tests.rs"]
mod tests;
