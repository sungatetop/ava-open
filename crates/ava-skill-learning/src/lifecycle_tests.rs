//! `lifecycle` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "ava_sl_lc_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn draft(content: &str, confidence: f64) -> LearnedSkillDraft {
    LearnedSkillDraft {
        name: "n".into(),
        description: "d".into(),
        scope: crate::types::SkillLearningScope::Project,
        source_instinct_ids: vec![],
        confidence,
        content: content.into(),
        output_path: "/tmp".into(),
    }
}

fn existing(content: &str) -> ExistingSkill {
    ExistingSkill::from_content("e".into(), "/tmp/e/SKILL.md".into(), content.into())
}

const GENERATED_FM: &str = "---\nname: e\norigin: skill-learning\n---\n";

/// frontmatter 内带 confidence 的生成 skill 内容（confidence 必须在闭合 `---` 之前）。
fn generated_fm_with_confidence(confidence: &str) -> String {
    format!("---\nname: e\norigin: skill-learning\nconfidence: {confidence}\n---\n")
}

#[test]
fn overlap_is_containment_not_jaccard() {
    // 交集 4 / min(4, 8) = 1.0（Jaccard 会是 4/8 = 0.5）。
    let a = tokenize("alpha beta gamma delta");
    let b = tokenize("alpha beta gamma delta epsilon zeta eta theta");
    assert_eq!(overlap_score(&a, &b), 1.0);
    let b2 = tokenize("alpha beta gamma delta epsilon zeta");
    assert_eq!(overlap_score(&a, &b2), 1.0);
    // 部分包含：交集 3 / min(4, 5) = 0.75。
    let c = tokenize("alpha beta gamma omega");
    assert!((overlap_score(&a, &c) - 0.75).abs() < 1e-9);
    assert_eq!(overlap_score(&a, &HashSet::new()), 0.0);
}

#[test]
fn no_overlap_creates() {
    let d = draft("alpha beta gamma delta", 0.8);
    let e = existing("totally unrelated content here");
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Create
    ));
}

#[test]
fn user_skill_is_protected() {
    let d = draft("alpha beta gamma delta epsilon zeta eta", 0.8);
    let e = existing("alpha beta gamma delta epsilon zeta eta theta iota");
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Skip
    ));
}

#[test]
fn replace_when_higher_confidence() {
    let d = draft("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda", 0.9);
    let e = existing(&format!(
        "{}alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        generated_fm_with_confidence("0.5")
    ));
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Replace { .. }
    ));
}

#[test]
fn replace_requires_draft_confidence_at_least_075() {
    // 重叠 1.0、gap 0.2，但草稿置信度 0.7 < 0.75 → Merge。
    let d = draft("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda", 0.7);
    let e = existing(&format!(
        "{}alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        generated_fm_with_confidence("0.5")
    ));
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Merge { .. }
    ));
}

#[test]
fn no_replace_when_confidence_gap_below_015() {
    // gap 0.05 < 0.15，内容长度相近 → Merge。
    let d = draft("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda", 0.8);
    let e = existing(&format!(
        "{}alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        generated_fm_with_confidence("0.85")
    ));
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Merge { .. }
    ));
}

#[test]
fn replace_via_content_gap() {
    // gap 0.05 但草稿内容多出 >160 字符 → Replace。
    let long_body = "alpha beta gamma delta epsilon zeta eta theta iota kappa ".repeat(8);
    let d = draft(long_body.trim(), 0.9);
    let e = existing(&format!(
        "{}alpha beta gamma delta epsilon zeta eta theta iota kappa",
        generated_fm_with_confidence("0.85")
    ));
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Replace { .. }
    ));
}

#[test]
fn replace_via_archived_status() {
    // 目标已 archived：绕过 gap 条件，直接 Replace。
    let content = "---\nname: e\norigin: skill-learning\nstatus: archived\n---\nalpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
    let d = draft("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda", 0.9);
    assert!(matches!(
        decide_skill_lifecycle(&d, &[existing(content)]),
        SkillLifecycleDecision::Replace { .. }
    ));
}

#[test]
fn merge_on_partial_overlap() {
    // 交集 3 / min(4, 6) = 0.75 ≥ 0.72 且草稿 0.9、目标缺省 0.5 → Replace；
    // 改用置信度 0.7 的草稿 → Merge（0.35 ≤ score）。
    let d = draft("alpha beta gamma omega", 0.7);
    let e = existing(&format!("{GENERATED_FM}alpha beta gamma omega sigma"));
    assert!(matches!(
        decide_skill_lifecycle(&d, &[e]),
        SkillLifecycleDecision::Merge { .. }
    ));
}

#[test]
fn origin_detected() {
    assert!(is_skill_learning_generated("---\norigin: skill-learning\n---\nbody"));
    assert!(!is_skill_learning_generated("---\nname: x\n---\nbody"));
    // 正文中的 origin 行不属于 frontmatter，不应误判。
    assert!(!is_skill_learning_generated(
        "body line one\norigin: skill-learning\n---\nmore"
    ));
}

#[test]
fn merge_patch_written_target_untouched() {
    let dir = temp_dir("merge");
    let skill_dir = dir.join("e");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let original = format!(
        "{}alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        generated_fm_with_confidence("0.5")
    );
    let skill_file = skill_dir.join("SKILL.md");
    std::fs::write(&skill_file, &original).unwrap();
    let target = ExistingSkill::from_content(
        "e".into(),
        skill_file.to_string_lossy().to_string(),
        original.clone(),
    );
    let d = draft("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda", 0.7);

    let outcome = apply_skill_lifecycle(
        decide_skill_lifecycle(&d, &[target]),
        &d,
    )
    .unwrap();
    let patch_path = outcome.patch_path.expect("patch should be written");
    assert!(patch_path.is_file());
    assert_eq!(std::fs::read(&patch_path).unwrap(), build_merge_patch(&d).as_bytes());
    // 目标 SKILL.md 未被修改。
    assert_eq!(std::fs::read_to_string(&skill_file).unwrap(), original);
    assert!(outcome.active_path.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replace_archives_old_then_writes_new() {
    let dir = temp_dir("replace");
    let skill_dir = dir.join("e");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let content = format!(
        "{}alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        generated_fm_with_confidence("0.5")
    );
    let skill_file = skill_dir.join("SKILL.md");
    std::fs::write(&skill_file, &content).unwrap();
    let target = ExistingSkill::from_content(
        "e".into(),
        skill_file.to_string_lossy().to_string(),
        content,
    );
    let d = draft("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda", 0.9);
    let out_dir = dir.join("new-home");
    let d = LearnedSkillDraft { output_path: out_dir.to_string_lossy().to_string(), ..d };

    let outcome = apply_skill_lifecycle(
        decide_skill_lifecycle(&d, &[target]),
        &d,
    )
    .unwrap();

    // 旧目录已被 rename 到 .archive/，且带 manifest。
    assert!(!skill_dir.exists());
    let archived = outcome.archived_path.expect("archived path");
    assert!(archived.starts_with(dir.join(".archive")));
    assert!(archived.join("SKILL.md").is_file());
    let manifest_path = outcome.manifest_path.expect("manifest path");
    assert_eq!(manifest_path.file_name().unwrap(), "replacement-manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["action"], "archive");
    assert_eq!(manifest["recoverable"], true);
    assert_eq!(manifest["oldSkill"], "e");
    // 新 skill 已写入。
    assert!(outcome.active_path.expect("active path").is_file());

    let _ = std::fs::remove_dir_all(&dir);
}
