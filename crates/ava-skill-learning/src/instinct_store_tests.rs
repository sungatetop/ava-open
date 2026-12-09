//! `instinct_store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::instinct::InstinctCandidate;
use crate::types::{InstinctDomain, InstinctSource};
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn opts() -> InstinctStoreOptions {
    let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    InstinctStoreOptions {
        root_dir: Some(std::env::temp_dir().join(format!(
            "ava_sl_inst_{}_{}",
            std::process::id(),
            n
        ))),
        project_id: Some("test-proj".into()),
        scope: Some(SkillLearningScope::Project),
    }
}

fn candidate(trigger: &str, action: &str, conf: f64) -> InstinctCandidate {
    InstinctCandidate {
        trigger: trigger.into(),
        action: action.into(),
        confidence: conf,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: Some("test-proj".into()),
        project_name: Some("Test".into()),
        evidence: vec!["e1".into()],
        evidence_outcome: Some(ObservationOutcome::Success),
        observation_ids: Some(vec!["o1".into()]),
    }
}

#[test]
fn save_load_roundtrip() {
    let o = opts();
    let s = save_instinct(create_instinct(candidate("t1", "a1", 0.5)), Some(&o)).unwrap();
    let all = load_instincts(Some(&o));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].instinct.id, s.instinct.id);
}

#[test]
fn upsert_merges_and_promotes() {
    let o = opts();
    // 首次 pending 0.7
    upsert_instinct(create_instinct(candidate("t", "a", 0.7)), Some(&o)).unwrap();
    // 再次成功 +0.05 → 0.75
    upsert_instinct(create_instinct(candidate("t", "a", 0.7)), Some(&o)).unwrap();
    let all = load_instincts(Some(&o));
    assert_eq!(all.len(), 1);
    assert!((all[0].instinct.confidence - 0.75).abs() < 1e-9);
}

#[test]
fn contradiction_conflict_hold() {
    let o = opts();
    let base = candidate("t", "Prefer A; avoid B.", 0.2);
    upsert_instinct(create_instinct(base), Some(&o)).unwrap();
    let contra = candidate("t", "Avoid A; prefer B.", 0.2);
    upsert_instinct(create_instinct(contra), Some(&o)).unwrap();
    let all = load_instincts(Some(&o));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].instinct.status, InstinctStatus::ConflictHold);
}

#[test]
fn status_transitions_to_active() {
    let o = opts();
    // 多次成功累积到 0.8
    let mut c = candidate("t2", "a2", 0.7);
    upsert_instinct(create_instinct(c.clone()), Some(&o)).unwrap();
    upsert_instinct(create_instinct(c.clone()), Some(&o)).unwrap();
    upsert_instinct(create_instinct(c.clone()), Some(&o)).unwrap();
    // 0.7+0.05+0.05+0.05 = 0.85 → active
    let all = load_instincts(Some(&o));
    assert_eq!(all[0].instinct.status, InstinctStatus::Active);
    let _ = &mut c;
}

#[test]
fn decay_reduces_confidence() {
    let o = opts();
    let mut c = candidate("t3", "a3", 0.5);
    c.confidence = 0.5;
    // 构造一条 updated_at 为 2 周前的 instinct
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let two_weeks_ago = crate::instinct::unix_to_iso(now_secs - 2 * 7 * 86400);
    let mut stored = create_instinct(c);
    stored.instinct.updated_at = two_weeks_ago;
    save_instinct(stored, Some(&o)).unwrap();
    let n = decay_instinct_confidence(Some(&o)).unwrap();
    assert_eq!(n, 1);
    let all = load_instincts(Some(&o));
    assert!((all[0].instinct.confidence - 0.46).abs() < 1e-9);
}

#[test]
fn upsert_concurrent_updates_are_serialized() {
    let o = opts();
    let base = candidate("t-conc", "a-conc", 0.5);
    upsert_instinct(create_instinct(base.clone()), Some(&o)).unwrap();
    // 10 线程并发 upsert 相同 id（每次成功 +0.05）。
    let handles: Vec<_> = (0..10)
        .map(|_| {
            let o = o.clone();
            let c = base.clone();
            std::thread::spawn(move || {
                upsert_instinct(create_instinct(c), Some(&o)).unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let all = load_instincts(Some(&o));
    assert_eq!(all.len(), 1);
    // 目录锁串行化后每次 +0.05 全部生效：0.5 + 10*0.05 = 1.0
    // （无锁时后写者基于过期快照合并，会丢失部分更新）。
    assert!((all[0].instinct.confidence - 1.0).abs() < 1e-9);
}

#[test]
fn prune_removes_stale_pending_only() {
    let o = opts();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // 40 天前的 pending（应删）。
    let mut stale = create_instinct(candidate("t-stale", "a-stale", 0.5));
    stale.instinct.updated_at = crate::instinct::unix_to_iso(now_secs - 40 * 86400);
    let stale_id = stale.instinct.id.clone();
    save_instinct(stale, Some(&o)).unwrap();
    // 40 天前的 active（不删）。
    let mut active = create_instinct(candidate("t-active", "a-active", 0.9));
    active.instinct.status = InstinctStatus::Active;
    active.instinct.updated_at = crate::instinct::unix_to_iso(now_secs - 40 * 86400);
    let active_id = active.instinct.id.clone();
    save_instinct(active, Some(&o)).unwrap();
    // 新鲜的 pending（不删）。
    save_instinct(create_instinct(candidate("t-fresh", "a-fresh", 0.5)), Some(&o)).unwrap();

    let pruned = prune_pending_instincts(30, Some(&o)).unwrap();
    assert_eq!(pruned.len(), 1);
    assert_eq!(pruned[0].instinct.id, stale_id);
    let all = load_instincts(Some(&o));
    assert_eq!(all.len(), 2);
    let remaining: Vec<&str> = all.iter().map(|s| s.instinct.id.as_str()).collect();
    assert!(!remaining.contains(&stale_id.as_str()));
    assert!(remaining.contains(&active_id.as_str()));
}
