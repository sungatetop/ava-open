//! `skill_search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use serial_test::serial;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 唯一临时目录（测试结束由调用方清理）。
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_server_skill_search_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 写一个技能目录（frontmatter name/description + 指令正文）。
fn write_skill(root: &Path, name: &str, description: &str, body: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}"),
    )
    .unwrap();
}

/// 指定开关的装配设置（技能扫描 `root`，配置落 `cfg`，无启用门控）。
fn settings_for(root: &Path, cfg: &Path, enabled: bool) -> SkillSearchSettings {
    let app = AppSettings::new(cfg, crate::seat::SeatSlot::new());
    app.update_section(
        "skillLearning",
        &serde_json::json!({ "skill_search_enabled": enabled }),
    )
    .unwrap();
    SkillSearchSettings::new(
        app,
        Arc::new(Mutex::new(SkillLoader::new(vec![root.to_path_buf()]))),
        None,
    )
}

/// 两个技能的基础库（commit-helper 可被名字保底命中；note-taker 无交集）。
/// tag 隔离临时目录——测试并行运行，共享目录会被相互 remove 掉。
fn two_skill_root(tag: &str) -> PathBuf {
    let root = temp_dir(tag);
    write_skill(
        &root,
        "commit-helper",
        "Help write git commit messages.",
        "commit body",
    );
    write_skill(&root, "note-taker", "Take structured notes.", "note body");
    root
}

#[test]
#[serial]
fn search_enabled_by_default_and_toggleable() {
    let base = temp_dir("toggle");
    let root = base.join("skills");
    let cfg = base.join("cfg");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cfg).unwrap();
    // 默认开：总开关 true，for_session 构造发现器。
    let app = AppSettings::new(&cfg, crate::seat::SeatSlot::new());
    assert!(search_enabled(&app));
    assert!(settings_for(&root, &cfg, true).for_session().is_some());
    // 设置关闭：for_session 返回 None（零开销）。
    assert!(settings_for(&root, &cfg, false).for_session().is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
#[serial]
fn discovery_auto_loads_top_match_and_dedups() {
    let base = temp_dir("autoload");
    let cfg = base.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let root = two_skill_root("autoload_skills");
    let discovery = settings_for(&root, &cfg, true).for_session().unwrap();
    let text = discovery
        .discovery_text("please do commit helper work")
        .unwrap();
    assert!(text.starts_with("The following skills are auto-loaded for this task."));
    assert!(text.contains("<command-name>commit-helper</command-name>"));
    assert!(text.contains("<loaded-skill name=\"commit-helper\" path=\""));
    assert!(text.contains("SKILL.md"));
    assert!(text.contains("commit body"));
    // 单个命中已自动加载，无推荐段。
    assert!(!text.contains("Additional relevant skills"));

    // 会话去重：同 query 再问 → 无新结果 → None。
    assert!(discovery
        .discovery_text("please do commit helper work")
        .is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
#[serial]
fn discovery_auto_load_limit_is_two() {
    let base = temp_dir("limit2");
    let cfg = base.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let root = temp_dir("limit2_skills");
    // 3 个同构 commit 技能 + 9 个填充技能：命中词元 df=3 / N=12 → idf=ln4，
    // 三者得分完全相等，按索引序（名字序）稳定排序。
    for prefix in ["alpha", "beta", "gamma"] {
        write_skill(
            &root,
            &format!("{prefix}-commit"),
            "Commit helper.",
            "Commit instructions.",
        );
    }
    for i in 0..9 {
        write_skill(
            &root,
            &format!("filler-{i:02}"),
            "Unrelated filler.",
            "Nothing relevant here.",
        );
    }
    let discovery = settings_for(&root, &cfg, true).for_session().unwrap();

    let text = discovery.discovery_text("commit").unwrap();
    // 仅前 2 个自动加载。
    assert_eq!(text.matches("<loaded-skill ").count(), 2);
    assert!(text.contains("<loaded-skill name=\"alpha-commit\""));
    assert!(text.contains("<loaded-skill name=\"beta-commit\""));
    assert!(!text.contains("<loaded-skill name=\"gamma-commit\""));
    // 第 3 个进推荐列表。
    assert!(text.contains("Additional relevant skills were found but not auto-loaded"));
    assert!(text.contains("- gamma-commit: Commit helper."));
    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn discovery_truncates_loaded_content() {
    let base = temp_dir("truncate");
    let cfg = base.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let root = temp_dir("truncate_skills");
    let long_body = format!("{}TAILMARKER", "word ".repeat(4000));
    write_skill(&root, "pdf-export", "Export PDFs.", &long_body);
    write_skill(&root, "other-skill", "Something else.", "other body");
    let discovery = settings_for(&root, &cfg, true).for_session().unwrap();

    let text = discovery
        .discovery_text("please do pdf export work")
        .unwrap();
    assert!(text.contains("<loaded-skill name=\"pdf-export\""));
    // 正文截断至 12000 chars，尾部标记不出现。
    assert!(!text.contains("TAILMARKER"));
    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn discovery_respects_allow_gate() {
    let base = temp_dir("gate");
    let cfg = base.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let root = two_skill_root("gate_skills");
    let gate: AllowGate = Some(Arc::new(|| -> HashSet<String> {
        ["note-taker".to_string()].into_iter().collect()
    }));
    let app = {
        let settings = AppSettings::new(&cfg, crate::seat::SeatSlot::new());
        settings
            .update_section(
                "skillLearning",
                &serde_json::json!({ "skill_search_enabled": true }),
            )
            .unwrap();
        settings
    };
    let discovery = SkillSearchSettings::new(
        app,
        Arc::new(Mutex::new(SkillLoader::new(vec![root]))),
        gate,
    )
    .for_session()
    .unwrap();

    // 唯一命中的 commit-helper 被门控排除 → 空结果 → None。
    assert!(discovery
        .discovery_text("please do commit helper work")
        .is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
#[serial]
fn discovery_skips_empty_input_and_no_match() {
    let base = temp_dir("nomatch");
    let cfg = base.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let root = two_skill_root("nomatch_skills");
    let discovery = settings_for(&root, &cfg, true).for_session().unwrap();

    // 空输入零开销跳过。
    assert!(discovery.discovery_text("   ").is_none());
    // 无命中词元 → 空结果 → None。
    assert!(discovery.discovery_text("zzzqqq").is_none());
    let _ = fs::remove_dir_all(&base);
}
