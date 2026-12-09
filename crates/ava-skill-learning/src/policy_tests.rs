//! `policy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::types::{InstinctSource, InstinctStatus};

fn instinct(domain: InstinctDomain, trigger: &str, action: &str, conf: f64) -> Instinct {
    Instinct {
        id: "id".into(),
        trigger: trigger.into(),
        action: action.into(),
        confidence: conf,
        domain,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence: vec![],
        evidence_outcome: None,
        created_at: String::new(),
        updated_at: String::new(),
        status: InstinctStatus::Pending,
    }
}

#[test]
fn threshold_checked() {
    let low = vec![instinct(InstinctDomain::Project, "t", "a", 0.5)];
    assert!(!should_generate_skill_from_instincts(&low));
    let high = vec![instinct(InstinctDomain::Project, "t", "a", 0.8)];
    assert!(should_generate_skill_from_instincts(&high));
}

#[test]
fn name_normalized() {
    assert_eq!(normalize_skill_name("Foo Bar!!"), "foo-bar");
    assert_eq!(normalize_skill_name("---"), "learned-skill");
}

#[test]
fn scope_decision() {
    let g = vec![
        instinct(InstinctDomain::Git, "t", "a", 0.5),
        instinct(InstinctDomain::Security, "t", "a", 0.5),
    ];
    assert_eq!(decide_default_scope(&g), SkillLearningScope::Global);
    let p = vec![instinct(InstinctDomain::Project, "t", "a", 0.5)];
    assert_eq!(decide_default_scope(&p), SkillLearningScope::Project);
}
