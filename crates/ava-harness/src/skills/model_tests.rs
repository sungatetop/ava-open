//! `model` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tmp(name: &str, content: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_skill_model_{name}_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("skill")).unwrap();
    std::fs::write(dir.join("skill").join("SKILL.md"), content).unwrap();
    dir.join("skill").join("SKILL.md")
}

#[test]
fn parses_frontmatter_and_body() {
    let md = tmp(
        "parse",
        "---\nname: review\ndescription: Review code.\nallowed-tools: ReadFile, grep\n---\nYou are a reviewer.\n\nDo thorough review.",
    );
    let s = parse_skill(&md).unwrap();
    assert_eq!(s.name, "review");
    assert_eq!(s.description, "Review code.");
    assert!(s.instructions.contains("Do thorough review."));
    assert_eq!(s.allowed_tools, vec!["ReadFile".to_string(), "grep".to_string()]);
    assert!(s.path.ends_with("skill"));
}

#[test]
fn parses_frontmatter_hooks() {
    let md = tmp(
        "hook",
        "---\nname: review\ndescription: Review code.\nhooks:\n  UserPromptSubmit:\n    - hooks:\n        - type: command\n          command: guard.sh\n---\nbody",
    );
    let s = parse_skill(&md).unwrap();
    assert_eq!(s.name, "review");
    assert!(s.hooks.contains_key(&crate::hooks::HookEvent::UserPromptSubmit));
    assert_eq!(s.hooks[&crate::hooks::HookEvent::UserPromptSubmit].len(), 1);
    // 无 hooks 块 → 空配置。
    let plain = tmp("nohook", "---\nname: x\ndescription: y\n---\nbody");
    assert!(parse_skill(&plain).unwrap().hooks.is_empty());
}

#[test]
fn name_defaults_to_parent_dir() {
    let md = tmp("dirname", "---\ndescription: No name field.\n---\nbody");
    let s = parse_skill(&md).unwrap();
    assert_eq!(s.name, "skill");
    assert_eq!(s.description, "No name field.");
}

#[test]
fn no_frontmatter_uses_whole_body() {
    let md = tmp("nofm", "just body text");
    let s = parse_skill(&md).unwrap();
    assert_eq!(s.instructions, "just body text");
    assert!(s.description.is_empty());
}

#[test]
fn parses_when_to_use_and_defaults_empty() {
    let md = tmp(
        "when",
        "---\nname: edit\ndescription: Edit files.\nwhen-to-use: Use when editing files\n---\nbody",
    );
    let s = parse_skill(&md).unwrap();
    assert_eq!(s.when_to_use, "Use when editing files");

    let plain = tmp("nowhen", "---\nname: x\ndescription: y\n---\nbody");
    assert_eq!(parse_skill(&plain).unwrap().when_to_use, "");
}

#[test]
fn catalog_text_progressive_disclosure() {
    let entries = vec![
        SkillEntry { name: "pdf".into(), description: "Make PDFs.".into() },
        SkillEntry { name: "fmt".into(), description: "Format.".into() },
    ];
    let text = skill_catalog_text(&entries, None);
    assert!(text.contains("pdf: Make PDFs."));
    assert!(text.contains("fmt: Format."));
    assert!(text.contains("Skill tool"));

    let allowed: std::collections::HashSet<String> =
        ["pdf".to_string()].into_iter().collect();
    let filtered = skill_catalog_text(&entries, Some(&allowed));
    assert!(filtered.contains("pdf"));
    assert!(!filtered.contains("fmt"));
}

#[test]
fn empty_catalog_returns_empty() {
    assert_eq!(skill_catalog_text(&[], None), "");
}

#[test]
fn catalog_within_budget_keeps_full_descriptions() {
    let entries = vec![
        SkillEntry { name: "pdf".into(), description: "Make PDFs.".into() },
        SkillEntry { name: "fmt".into(), description: "Format code.".into() },
    ];
    let text = skill_catalog_within_budget(&entries, None, 8_000);
    assert!(text.contains("- pdf: Make PDFs."));
    assert!(text.contains("- fmt: Format code."));
}

#[test]
fn catalog_over_budget_truncates_descriptions_evenly() {
    let long = "x".repeat(200);
    let entries: Vec<SkillEntry> = (0..10)
        .map(|i| SkillEntry { name: format!("skill{i}"), description: long.clone() })
        .collect();
    // 预算仅够每条放约 30 字符描述。
    let text = skill_catalog_within_budget(&entries, None, 600);
    assert!(!text.contains(&long), "full description must be truncated");
    assert!(text.contains('-'));
    // 均摊后每条描述应远小于原始长度但高于仅名字的退化线。
    assert!(text.lines().count() == 11, "header + 10 entries");
    assert!(text.contains("skill0: xxx"));
}

#[test]
fn catalog_extreme_budget_degrades_to_names_only() {
    let entries: Vec<SkillEntry> = (0..5)
        .map(|i| SkillEntry { name: format!("skill{i}"), description: "y".repeat(500) })
        .collect();
    let text = skill_catalog_within_budget(&entries, None, 50);
    assert!(text.contains("- skill0"));
    assert!(!text.contains("skill0: "), "descriptions must be dropped in names-only mode");
}

#[test]
fn catalog_caps_single_description_at_limit() {
    let long = "z".repeat(4_000);
    let entries = vec![SkillEntry { name: "big".into(), description: long }];
    let text = skill_catalog_within_budget(&entries, None, DEFAULT_CATALOG_CHAR_BUDGET);
    let entry_line = text.lines().nth(1).unwrap();
    // `- big: ` 占 7 字符 + 1536 截断（含 `…`）。
    assert!(entry_line.chars().count() <= 7 + MAX_LISTING_DESC_CHARS);
    assert!(entry_line.ends_with('\u{2026}'));
}

#[test]
fn truncate_chars_is_multibyte_safe() {
    assert_eq!(truncate_chars("中文描述超出限制", 5), "中文描述\u{2026}");
    assert_eq!(truncate_chars("短", 5), "短");
}
