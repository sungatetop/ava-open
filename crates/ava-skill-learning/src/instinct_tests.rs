//! `instinct` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn cand(trigger: &str, action: &str, confidence: f64) -> InstinctCandidate {
    InstinctCandidate {
        trigger: trigger.into(),
        action: action.into(),
        confidence,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence: vec!["e".into()],
        evidence_outcome: None,
        observation_ids: None,
    }
}

#[test]
fn clamp_works() {
    assert_eq!(clamp_confidence(1.5), 1.0);
    assert_eq!(clamp_confidence(-0.2), 0.0);
    assert_eq!(clamp_confidence(0.756), 0.76);
}

#[test]
fn id_is_stable() {
    let a = build_instinct_id("When X", "Do Y", SkillLearningScope::Project);
    let b = build_instinct_id("When X", "Do Y", SkillLearningScope::Project);
    assert_eq!(a, b);
    assert!(a.starts_with("when-x-do-y-"));
}

#[test]
fn contradiction_detected() {
    let e = Instinct {
        id: "a".into(),
        trigger: "When X".into(),
        action: "Avoid A; prefer B.".into(),
        confidence: 0.5,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence: vec![],
        evidence_outcome: None,
        created_at: String::new(),
        updated_at: String::new(),
        status: InstinctStatus::Pending,
    };
    let i = Instinct {
        action: "Prefer A; avoid B.".into(),
        ..e.clone()
    };
    assert!(is_contradicting_instinct(&e, &i));
    let same = Instinct {
        action: "Prefer A; avoid B.".into(),
        ..e.clone()
    };
    // 相同 trigger + 相同 avoid/prefer 结构不算矛盾
    let not = Instinct {
        action: "Prefer A; avoid B.".into(),
        ..e
    };
    assert!(!is_contradicting_instinct(&same, &not));
}

#[test]
fn create_instinct_assigns_fields() {
    let s = create_instinct(cand("t", "a", 0.9));
    assert_eq!(s.instinct.status, InstinctStatus::Pending);
    assert_eq!(s.instinct.confidence, 0.9);
    assert!(!s.instinct.id.is_empty());
}
