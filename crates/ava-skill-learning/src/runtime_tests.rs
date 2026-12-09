//! `runtime` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::evolution::generate_skill_candidates;
use crate::instinct::{create_instinct, InstinctCandidate};
use crate::instinct_store::upsert_instinct;
use crate::types::{InstinctDomain, InstinctSource, InstinctStatus, ObservationOutcome};
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 清空进程内已分析水位（模拟进程重启，仅测试用）。
fn clear_analyzed() {
    *ANALYZED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "ava_sl_rt_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn candidate(i: usize, evidence: Vec<String>) -> InstinctCandidate {
    InstinctCandidate {
        trigger: "When editing config files".into(),
        // action 含序号：id 不同避免 upsert 按 id 合并；不含 "prefer"（避免
        // 同 trigger 不同目标被判定为矛盾而合并），trigger 相同保证同簇。
        // 文案避开 command 正则（user asks/command/run ），确保分类为 Skill。
        action: format!("Format config files with tabs {i}"),
        confidence: 0.9,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence,
        evidence_outcome: Some(ObservationOutcome::Success),
        observation_ids: None,
    }
}

#[test]
fn evolve_appends_evidence_to_high_overlap_skill() {
    let root = temp_dir("append");
    let cwd = root.join("ws");
    std::fs::create_dir_all(&cwd).unwrap();
    let runtime = SkillLearningRuntime::new(
        "p".into(),
        "p".into(),
        cwd.to_string_lossy().to_string(),
        Some(root.clone()),
        false,
    );
    for i in 0..3 {
        upsert_instinct(
            create_instinct(candidate(i, vec![format!("ev-{i}")])),
            Some(&runtime.inst_opts),
        )
        .unwrap();
    }
    // 预写同名高重叠 skill（用生成草稿的名字与内容，保证 overlap = 1.0）。
    let all: Vec<Instinct> = load_instincts(Some(&runtime.inst_opts))
        .into_iter()
        .map(|s| s.instinct)
        .collect();
    let draft = generate_skill_candidates(&all, Some(&cwd.to_string_lossy()))
        .into_iter()
        .next()
        .expect("cluster should produce a draft");
    let skill_dir = PathBuf::from(&draft.output_path);
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), &draft.content).unwrap();

    runtime.evolve();

    let out = std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap();
    assert!(out.contains("## Learned evidence ("));
    assert!(out.contains("- ev-0"));
    // 走 append 路径：无归档、无补丁。
    assert!(!skill_dir.parent().unwrap().join(".archive").exists());
    assert!(!skill_dir.join("learned-skill.patch.md").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn schedule_persists_watermark_and_avoids_replay() {
    clear_analyzed();
    let root = temp_dir("watermark");
    let cwd = root.join("ws");
    std::fs::create_dir_all(&cwd).unwrap();
    let runtime = SkillLearningRuntime::new(
        "p".into(),
        "p".into(),
        cwd.to_string_lossy().to_string(),
        Some(root.clone()),
        false,
    );
    let correction = || RecordFields {
        message_text: Some("不要用 A，应该用 B".into()),
        ..Default::default()
    };
    runtime.record(ObservationEvent::UserMessage, "s1", 1, correction());
    runtime.schedule();
    let inst_opts = &runtime.inst_opts;
    let confidence = || {
        load_instincts(Some(inst_opts))
            .first()
            .map(|s| s.instinct.confidence)
            .unwrap_or(0.0)
    };
    assert!((confidence() - 0.7).abs() < 1e-9);
    // 水位已写盘并指向最后一条观察。
    let last_id = read_observations(Some(&runtime.obs_opts))
        .last()
        .unwrap()
        .id
        .clone();
    assert_eq!(
        load_analysis_watermark(Some(&runtime.obs_opts)).as_deref(),
        Some(last_id.as_str())
    );

    // 模拟进程重启：清空进程内水位，仅靠持久化水位去重，不重放历史观察。
    clear_analyzed();
    runtime.schedule();
    assert!((confidence() - 0.7).abs() < 1e-9);

    // 新观察到达：仅分析新增部分（同 trigger +0.05）。
    runtime.record(ObservationEvent::UserMessage, "s1", 2, correction());
    runtime.schedule();
    let stored = load_instincts(Some(inst_opts));
    assert_eq!(stored.len(), 1);
    assert!((stored[0].instinct.confidence - 0.75).abs() < 1e-9);
    assert_eq!(stored[0].instinct.status, InstinctStatus::Pending);
    let _ = std::fs::remove_dir_all(&root);
}

/// agent 分类候选：action 含 "debug"（触发 agent 正则）且避开 command 正则；
/// ≥4 条同 trigger 才满足 agent 分类的最小簇条件。
fn agent_candidate(i: usize) -> InstinctCandidate {
    InstinctCandidate {
        trigger: "When editing config files".into(),
        action: format!("Debug config files with tabs {i}"),
        confidence: 0.9,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence: vec![format!("ev-{i}")],
        evidence_outcome: Some(ObservationOutcome::Success),
        observation_ids: None,
    }
}

#[test]
fn evolve_writes_learned_agent_and_is_idempotent() {
    let root = temp_dir("agent");
    let cwd = root.join("ws");
    std::fs::create_dir_all(&cwd).unwrap();
    let runtime = SkillLearningRuntime::new(
        "p".into(),
        "p".into(),
        cwd.to_string_lossy().to_string(),
        Some(root.clone()),
        false,
    );
    for i in 0..4 {
        upsert_instinct(create_instinct(agent_candidate(i)), Some(&runtime.inst_opts))
            .unwrap();
    }
    runtime.evolve();

    let all: Vec<Instinct> = load_instincts(Some(&runtime.inst_opts))
        .into_iter()
        .map(|s| s.instinct)
        .collect();
    let drafts = generate_agent_candidates(&all, Some(&cwd.to_string_lossy()));
    assert_eq!(drafts.len(), 1);
    let file = PathBuf::from(&drafts[0].output_path).join(format!("{}.md", drafts[0].name));
    let content = std::fs::read_to_string(&file).unwrap();
    assert!(content.contains("origin: skill-learning"));
    assert!(content.contains("You are the "));
    assert!(content.contains("## Playbook"));
    assert!(content.contains("- ev-0"));
    // 幂等：再次 evolve 命中重叠跳过，不改写。
    runtime.evolve();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn evolve_agent_skips_similar_existing_agent() {
    let root = temp_dir("agent-skip");
    let cwd = root.join("ws");
    let agents_dir = cwd.join(".ava").join("agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let user_agent = agents_dir.join("custom-debugger.md");
    let user_content =
        "---\nname: custom-debugger\ndescription: Debug config files with tabs\n---\nDebug config files carefully.";
    std::fs::write(&user_agent, user_content).unwrap();
    let runtime = SkillLearningRuntime::new(
        "p".into(),
        "p".into(),
        cwd.to_string_lossy().to_string(),
        Some(root.clone()),
        false,
    );
    for i in 0..4 {
        upsert_instinct(create_instinct(agent_candidate(i)), Some(&runtime.inst_opts))
            .unwrap();
    }
    runtime.evolve();

    // 相似既有 agent 不被覆盖，也未新增 learned-agent-*。
    assert_eq!(std::fs::read_to_string(&user_agent).unwrap(), user_content);
    let no_learned = std::fs::read_dir(&agents_dir)
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().starts_with("learned-agent"));
    assert!(no_learned);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn evolve_skips_user_authored_high_overlap_skill() {
    let root = temp_dir("user");
    let cwd = root.join("ws");
    std::fs::create_dir_all(&cwd).unwrap();
    let runtime = SkillLearningRuntime::new(
        "p".into(),
        "p".into(),
        cwd.to_string_lossy().to_string(),
        Some(root.clone()),
        false,
    );
    for i in 0..3 {
        upsert_instinct(
            create_instinct(candidate(i, vec![format!("ev-{i}")])),
            Some(&runtime.inst_opts),
        )
        .unwrap();
    }
    let all: Vec<Instinct> = load_instincts(Some(&runtime.inst_opts))
        .into_iter()
        .map(|s| s.instinct)
        .collect();
    let draft = generate_skill_candidates(&all, Some(&cwd.to_string_lossy()))
        .into_iter()
        .next()
        .expect("cluster should produce a draft");
    // 用户手写 skill（无 origin 标记），高重叠内容。
    let skill_dir = PathBuf::from(&draft.output_path);
    std::fs::create_dir_all(&skill_dir).unwrap();
    let user_content = format!(
        "---\nname: {}\ndescription: hand written\n---\n{}",
        draft.name,
        draft.content.split("---").last().unwrap_or("body")
    );
    std::fs::write(skill_dir.join("SKILL.md"), &user_content).unwrap();

    runtime.evolve();

    // 用户手写 skill 不被追加、不被覆盖。
    assert_eq!(
        std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
        user_content
    );
    let _ = std::fs::remove_dir_all(&root);
}
