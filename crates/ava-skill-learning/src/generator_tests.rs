//! `generator` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::types::{InstinctDomain, InstinctSource, InstinctStatus};

fn instinct(action: &str) -> Instinct {
    Instinct {
        id: "id-1".into(),
        trigger: "When X".into(),
        action: action.into(),
        confidence: 0.8,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: None,
        project_name: None,
        evidence: vec!["evidence-1".into()],
        evidence_outcome: None,
        created_at: String::new(),
        updated_at: String::new(),
        status: InstinctStatus::Active,
    }
}

#[test]
fn draft_has_origin_marker() {
    let draft = generate_skill_draft(
        &[instinct("Do the thing")],
        Some("/tmp"),
        SkillLearningScope::Project,
    );
    assert!(draft.content.contains("origin: skill-learning"));
    assert!(draft.content.contains("## Trigger"));
    assert!(draft.content.contains("## Action"));
    assert!(draft.content.contains("## Evidence"));
    assert!(draft.output_path.contains(".ava"));
    assert!(draft.output_path.contains("skills"));
}

#[test]
fn name_normalized() {
    let draft = generate_skill_draft(
        &[instinct("Do the thing")],
        Some("/tmp"),
        SkillLearningScope::Project,
    );
    assert_eq!(draft.name, normalize_skill_name(&draft.name));
}

#[cfg(test)]
mod agent {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "ava_sl_gen_agent_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn draft_content_markers_and_path() {
        let mut i = instinct("Run the learned multi-step workflow");
        i.trigger = "When tests fail repeatedly".into();
        let draft = generate_agent_draft(&[i], Some("/tmp"), SkillLearningScope::Project);
        assert!(draft.content.contains("origin: skill-learning"));
        assert!(draft.content.contains("evolved_from: [\"id-1\"]"));
        assert!(draft.content.contains("You are the "));
        assert!(draft.content.contains("## Triggers"));
        assert!(draft.content.contains("## Playbook"));
        assert!(draft.content.contains("## Evidence"));
        assert!(draft.content.contains("- When tests fail repeatedly"));
        assert_eq!(draft.description, "When tests fail repeatedly");
        assert!(draft.output_path.contains(".ava"));
        assert!(draft.output_path.contains("agents"));
    }

    #[test]
    fn name_excludes_agent_trigger_stop_words() {
        let mut i = instinct("Research root causes with logs");
        // trigger 含 agent 触发词（debug/investigate/research）时不得进入名称。
        i.trigger = "Debug investigate the flaky tests".into();
        let draft = generate_agent_draft(&[i], Some("/tmp"), SkillLearningScope::Project);
        assert_eq!(draft.name, "learned-agent-flaky-tests-root-causes");
    }

    #[test]
    fn write_skips_existing_file() {
        let dir = temp_dir("skip");
        let draft = generate_agent_draft(
            &[instinct("Do the thing")],
            Some(dir.to_string_lossy().as_ref()),
            SkillLearningScope::Project,
        );
        let first = write_learned_agent(&draft).unwrap();
        assert!(first.is_file());
        std::fs::write(&first, "custom user content").unwrap();
        // 同名已存在 → 跳过不改写。
        let second = write_learned_agent(&draft).unwrap();
        assert_eq!(second, first);
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "custom user content");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn global_path_uses_data_dir() {
        let path = get_learned_agent_path(SkillLearningScope::Global, Some("/tmp"));
        assert!(path.ends_with("agents"));
        assert!(!path.starts_with("/tmp"));
    }
}

#[cfg(test)]
mod append_evidence {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "ava_sl_gen_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn skill_file(dir: &Path, content: &str) -> ExistingSkill {
        let skill_dir = dir.join("e");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let file = skill_dir.join("SKILL.md");
        std::fs::write(&file, content).unwrap();
        ExistingSkill::from_content(
            "e".into(),
            file.to_string_lossy().to_string(),
            content.into(),
        )
    }

    fn instinct_with_evidence(entries: Vec<String>) -> Instinct {
        let mut i = instinct("Do the thing");
        i.evidence = entries;
        i
    }

    #[test]
    fn append_writes_evidence_block() {
        let dir = temp_dir("block");
        let content = "---\nname: e\norigin: skill-learning\n---\n# E\n";
        let target = skill_file(&dir, content);
        let inst = instinct_with_evidence(vec!["observed X".into(), "observed Y".into()]);
        let path = append_instinct_evidence(&target, &[inst]).unwrap();
        let out = std::fs::read_to_string(path).unwrap();
        assert!(out.starts_with(content));
        assert!(out.contains("## Learned evidence ("));
        assert!(out.contains("- observed X"));
        assert!(out.contains("- observed Y"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_skipped_when_file_at_size_cap() {
        let dir = temp_dir("cap");
        let content = format!("---\nname: e\norigin: skill-learning\n---\n{}", "x".repeat(50_000));
        let target = skill_file(&dir, &content);
        let inst = instinct_with_evidence(vec!["observed X".into()]);
        let path = append_instinct_evidence(&target, &[inst]).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_truncates_merged_over_cap_at_char_boundary() {
        let dir = temp_dir("trunc");
        // 多字节字符（✓ 为 3 字节）：文件 <50KB 不跳过，合并后 >50KB 触发截断。
        let content = format!(
            "---\nname: e\norigin: skill-learning\n---\n{}",
            "✓".repeat(16_600)
        );
        let target = skill_file(&dir, &content);
        let long_evidence = "长证据 ".repeat(40);
        let inst = instinct_with_evidence(vec![long_evidence; 20]);
        let path = append_instinct_evidence(&target, &[inst]).unwrap();
        let out = std::fs::read_to_string(path).unwrap();
        assert!(out.len() <= 50_000);
        // 截断点落在字符边界（read_to_string 成功已隐含 UTF-8 合法）。
        assert!(out.starts_with("---\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_caps_evidence_lines_with_omitted_marker() {
        let dir = temp_dir("lines");
        let content = "---\nname: e\norigin: skill-learning\n---\n# E\n";
        let target = skill_file(&dir, content);
        let evidence: Vec<String> = (0..25).map(|n| format!("ev-{n}")).collect();
        let inst = instinct_with_evidence(evidence);
        let path = append_instinct_evidence(&target, &[inst]).unwrap();
        let out = std::fs::read_to_string(path).unwrap();
        let kept = out.lines().filter(|l| l.starts_with("- ev-")).count();
        assert_eq!(kept, 20);
        assert!(out.contains("- [... 5 more evidence entries omitted]"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
