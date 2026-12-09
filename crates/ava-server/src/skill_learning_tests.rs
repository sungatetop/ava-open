//! `skill_learning` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_skill_learning::types::{
    InstinctDomain, InstinctSource, InstinctStatus, SkillLearningScope,
};
use ava_skill_learning::{save_instinct, InstinctStoreOptions};
use serial_test::serial;

/// 唯一临时目录（测试结束由调用方清理）。
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_server_skill_learning_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn enabled_settings(
    dir: &Path,
    root: std::path::PathBuf,
) -> (SkillLearningSettings, UserPartition) {
    let settings = crate::app_settings::AppSettings::new(dir, crate::seat::SeatSlot::new());
    settings
        .update_section("skillLearning", &serde_json::json!({ "enabled": true }))
        .unwrap();
    (
        SkillLearningSettings::new(settings).with_root_dir(root),
        UserPartition::public(dir),
    )
}

fn instinct(trigger: &str, action: &str, id: &str) -> ava_skill_learning::types::Instinct {
    ava_skill_learning::types::Instinct {
        id: id.to_string(),
        trigger: trigger.to_string(),
        action: action.to_string(),
        confidence: 0.85,
        domain: InstinctDomain::Workflow,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: Some("p1".to_string()),
        project_name: Some("P".to_string()),
        evidence: vec!["e1".to_string(), "e2".to_string(), "e3".to_string()],
        evidence_outcome: Some(ObservationOutcome::Success),
        created_at: "2026-09-04T00:00:00Z".to_string(),
        updated_at: "2026-09-04T00:00:00Z".to_string(),
        status: InstinctStatus::Active,
    }
}

#[tokio::test]
#[serial]
async fn disabled_yields_no_observer() {
    let dir = temp_dir("disabled");
    let settings = crate::app_settings::AppSettings::new(&dir, crate::seat::SeatSlot::new());
    let sl = SkillLearningSettings::new(settings);
    let partition = UserPartition::public(&dir);
    assert!(sl
        .for_workspace_in(&partition, Path::new("/tmp/ws"))
        .is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 两个用户分区的学习数据根互不相同（去进程级全局化的最小隔离断言）。
#[test]
fn user_partitions_have_distinct_skill_learning_roots() {
    let dir = temp_dir("partition_roots");
    let p1 = UserPartition::for_user(&dir, "11111111-1111-4111-8111-111111111111").unwrap();
    let p2 = UserPartition::for_user(&dir, "22222222-2222-4222-8222-222222222222").unwrap();
    assert_ne!(p1.skill_learning(), p2.skill_learning());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn correction_creates_instinct() {
    let base = temp_dir("correction");
    let root = base.join("root");
    let ws = base.join("ws");
    let cfg_dir = base.join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (sl, partition) = enabled_settings(&cfg_dir, root.clone());
    let observer = sl.for_workspace_in(&partition, &ws).unwrap();
    observer.on_user_message("s1", 0, "不要用 A，应该用 B");
    observer.schedule();
    let inst_opts = InstinctStoreOptions {
        root_dir: Some(root),
        project_id: Some(ava_harness::transcript::project_dir_for(&ws)),
        ..Default::default()
    };
    let instincts = ava_skill_learning::load_instincts(Some(&inst_opts));
    assert_eq!(instincts.len(), 1);
    assert!((instincts[0].instinct.confidence - 0.7).abs() < f64::EPSILON);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
#[serial]
async fn instincts_evolve_to_skill() {
    let base = temp_dir("evolve");
    let root = base.join("root");
    let ws = base.join("ws");
    let cfg_dir = base.join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();
    // 预置 3 条同簇 Active instinct（≥ min_confidence，触发聚类生成）。
    let inst_opts = InstinctStoreOptions {
        root_dir: Some(root.clone()),
        project_id: Some(ava_harness::transcript::project_dir_for(&ws)),
        ..Default::default()
    };
    for (i, action) in ["Do Y1", "Do Y2", "Do Y3"].iter().enumerate() {
        save_instinct(
            ava_skill_learning::StoredInstinct {
                instinct: instinct("When X", action, &format!("inst-{i}")),
                observation_ids: None,
            },
            Some(&inst_opts),
        )
        .unwrap();
    }
    let (sl, partition) = enabled_settings(&cfg_dir, root);
    let observer = sl.for_workspace_in(&partition, &ws).unwrap();
    observer.on_user_message("s1", 0, "hello");
    observer.schedule();
    let skill_file = ws
        .join(".ava")
        .join("skills")
        .join("workflow-learned-pattern")
        .join("SKILL.md");
    let content = std::fs::read_to_string(&skill_file).unwrap();
    assert!(content.contains("origin: skill-learning"));
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
#[serial]
async fn user_skill_is_protected() {
    let base = temp_dir("protect");
    let root = base.join("root");
    let ws = base.join("ws");
    let cfg_dir = base.join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let inst_opts = InstinctStoreOptions {
        root_dir: Some(root.clone()),
        project_id: Some(ava_harness::transcript::project_dir_for(&ws)),
        ..Default::default()
    };
    for (i, action) in ["Do Y1", "Do Y2", "Do Y3"].iter().enumerate() {
        save_instinct(
            ava_skill_learning::StoredInstinct {
                instinct: instinct("When X", action, &format!("inst-{i}")),
                observation_ids: None,
            },
            Some(&inst_opts),
        )
        .unwrap();
    }
    // 预置用户手写 skill（无 origin 标记，内容与草稿高度重叠）。
    let skill_dir = ws
        .join(".ava")
        .join("skills")
        .join("workflow-learned-pattern");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let user_content = "---\nname: workflow-learned-pattern\n---\n# Workflow\n\nWhen X Do Y1 Do Y2 Do Y3 workflow pattern evidence e1 e2 e3 apply smallest edit prefer locate symbols inspect context.\n";
    std::fs::write(skill_dir.join("SKILL.md"), user_content).unwrap();
    let (sl, partition) = enabled_settings(&cfg_dir, root);
    let observer = sl.for_workspace_in(&partition, &ws).unwrap();
    observer.on_user_message("s1", 0, "hello");
    observer.schedule();
    // 用户手写 skill 未被覆盖。
    let after = std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap();
    assert_eq!(after, user_content);
    let _ = std::fs::remove_dir_all(&base);
}
