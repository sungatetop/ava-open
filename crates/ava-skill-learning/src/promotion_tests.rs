//! `promotion` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::instinct::{create_instinct, InstinctCandidate};
use crate::instinct_store::upsert_instinct;
use crate::types::{InstinctDomain, InstinctSource, InstinctStatus, ObservationOutcome};
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn root() -> std::path::PathBuf {
    let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "ava_sl_promo_{}_{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn candidate(pid: &str, trigger: &str, action: &str, conf: f64) -> InstinctCandidate {
    InstinctCandidate {
        trigger: trigger.into(),
        action: action.into(),
        confidence: conf,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: Some(pid.into()),
        project_name: Some(pid.into()),
        evidence: vec![format!("e-{pid}")],
        evidence_outcome: Some(ObservationOutcome::Success),
        observation_ids: Some(vec![format!("o-{pid}")]),
    }
}

fn seed(root_dir: &Path, pid: &str, trigger: &str, action: &str, conf: f64) {
    let opts = InstinctStoreOptions {
        root_dir: Some(root_dir.to_path_buf()),
        project_id: Some(pid.into()),
        ..Default::default()
    };
    upsert_instinct(create_instinct(candidate(pid, trigger, action, conf)), Some(&opts))
        .unwrap();
}

#[test]
fn promotes_when_two_projects_and_high_confidence() {
    let root_dir = root();
    seed(&root_dir, "p1", "When X", "Prefer Y.", 0.85);
    seed(&root_dir, "p2", "when x", "prefer y.", 0.9);
    let created = promote_cross_project(Some(&root_dir)).unwrap();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].instinct.scope, SkillLearningScope::Global);
    assert!(created[0].instinct.project_id.is_none());
    // 幂等：重复执行不再创建。
    assert!(promote_cross_project(Some(&root_dir)).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn skips_low_confidence_or_single_project() {
    let root_dir = root();
    seed(&root_dir, "p1", "When A", "Prefer B.", 0.85);
    seed(&root_dir, "p2", "When A", "Prefer B.", 0.5); // avg 0.675 < 0.8
    seed(&root_dir, "p1", "When C", "Prefer D.", 0.9); // 单项目
    assert!(promote_cross_project(Some(&root_dir)).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn status_preserved_and_evidence_merged() {
    let root_dir = root();
    seed(&root_dir, "p1", "When E", "Prefer F.", 0.85);
    seed(&root_dir, "p2", "When E", "Prefer F.", 0.85);
    let created = promote_cross_project(Some(&root_dir)).unwrap();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].instinct.status, InstinctStatus::Active);
    assert_eq!(created[0].instinct.evidence.len(), 2);
    let dir = global_instincts_dir(Some(&root_dir));
    assert!(dir.join(format!("{}.json", created[0].instinct.id)).is_file());
    let _ = std::fs::remove_dir_all(&root_dir);
}
