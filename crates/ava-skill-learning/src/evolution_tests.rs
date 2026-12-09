//! `evolution` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::types::{InstinctDomain, InstinctSource};

fn instinct(trigger: &str, action: &str, conf: f64, status: InstinctStatus) -> Instinct {
    Instinct {
        id: format!("{trigger}-{action}"),
        trigger: trigger.into(),
        action: action.into(),
        confidence: conf,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence: vec![],
        evidence_outcome: None,
        created_at: String::new(),
        updated_at: String::new(),
        status,
    }
}

#[test]
fn cluster_requires_min_size() {
    // 默认 min_cluster_size = 3
    // 只有 2 条 → 不聚类
    let two = vec![
        instinct("When X", "Do Y", 0.9, InstinctStatus::Active),
        instinct("When X", "Do Y", 0.9, InstinctStatus::Active),
    ];
    assert!(cluster_instincts(&two).is_empty());
    // 3 条同 trigger → 聚类
    let three = vec![
        instinct("When X", "Do Y", 0.6, InstinctStatus::Active),
        instinct("When X", "Do Y", 0.7, InstinctStatus::Active),
        instinct("When X", "Do Y", 0.8, InstinctStatus::Active),
    ];
    let out = cluster_instincts(&three);
    assert_eq!(out.len(), 1);
}

#[test]
fn classify_target() {
    let s = vec![instinct("When X", "Do Y", 0.5, InstinctStatus::Active)];
    assert_eq!(classify_evolution_target(&s), EvolutionTarget::Skill);
    let c = vec![instinct("When user asks to run", "run x", 0.5, InstinctStatus::Active)];
    assert_eq!(classify_evolution_target(&c), EvolutionTarget::Command);
}

#[test]
fn generate_skill_candidates_filters() {
    // 默认 min_cluster_size=3，min_confidence=0.75
    let three = vec![
        instinct("When X", "Do Y", 0.8, InstinctStatus::Active),
        instinct("When X", "Do Y", 0.8, InstinctStatus::Active),
        instinct("When X", "Do Y", 0.8, InstinctStatus::Active),
    ];
    let drafts = generate_skill_candidates(&three, Some("/tmp"));
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].name, "workflow-learned-pattern");
}
