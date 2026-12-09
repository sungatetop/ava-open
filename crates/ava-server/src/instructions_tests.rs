//! `instructions` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::env;

fn tmpdir(name: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("ava_instructions_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn loads_global_and_project_files_in_order() {
    let data = tmpdir("data");
    let ws = tmpdir("ws");
    let ws_ava = ws.join(".ava");
    std::fs::create_dir_all(&ws_ava).unwrap();
    std::fs::write(data.join("AGENTS.md"), "global rules").unwrap();
    std::fs::write(ws.join("AGENTS.md"), "project rules").unwrap();
    std::fs::write(ws_ava.join("AGENTS.md"), "ava rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("<global AGENTS.md>\nglobal rules\n</global AGENTS.md>"));
    assert!(out.contains("<AGENTS.md>\nproject rules\n</AGENTS.md>"));
    assert!(out.contains("<.ava/AGENTS.md>\nava rules\n</.ava/AGENTS.md>"));
    // 顺序：global 在前，project 在后。
    let g = out.find("global rules").unwrap();
    let p = out.find("project rules").unwrap();
    let a = out.find("ava rules").unwrap();
    assert!(g < p && p < a);
}

#[test]
#[serial]
fn returns_none_when_no_instruction_files() {
    let data = tmpdir("data_empty");
    let ws = tmpdir("ws_empty");
    let loader = InstructionsLoader::new(&data, &ws);
    assert!(loader.load().is_none());
}

#[test]
#[serial]
fn skips_empty_and_missing_files() {
    let data = tmpdir("data_skip");
    let ws = tmpdir("ws_skip");
    std::fs::write(data.join("AGENTS.md"), "   \n  ").unwrap();
    let loader = InstructionsLoader::new(&data, &ws);
    assert!(loader.load().is_none());
}

#[test]
#[serial]
fn nested_discovery_loads_subdir_rules() {
    let data = tmpdir("data_nested");
    let ws = tmpdir("ws_nested");
    let rules = ws.join(".ava").join("rules");
    let sub = rules.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(ws.join("AGENTS.md"), "root rules").unwrap();
    std::fs::write(rules.join("backend.md"), "backend rules").unwrap();
    std::fs::write(sub.join("nested.md"), "nested rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("root rules"));
    assert!(out.contains("backend rules"));
    assert!(out.contains("nested rules"));
}

#[test]
#[serial]
fn include_directive_expands_recursively() {
    let data = tmpdir("data_inc");
    let ws = tmpdir("ws_inc");
    std::fs::write(
        ws.join("AGENTS.md"),
        "main rules\n\n@./shared/extra.md\n@./shared/style.md",
    )
    .unwrap();
    let shared = ws.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("extra.md"), "extra rules").unwrap();
    std::fs::write(shared.join("style.md"), "style rules\n\n@./style2.md").unwrap();
    std::fs::write(shared.join("style2.md"), "style2 rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("main rules"));
    assert!(out.contains("extra rules"));
    assert!(out.contains("style rules"));
    assert!(out.contains("style2 rules"));
}

#[test]
#[serial]
fn include_directive_dedups_and_limits_depth() {
    let data = tmpdir("data_incd");
    let ws = tmpdir("ws_incd");
    // 自引用 + 循环引用：应去重，不无限递归。
    std::fs::write(ws.join("AGENTS.md"), "main\n@./a.md").unwrap();
    std::fs::write(ws.join("a.md"), "a rules\n@./b.md\n@./a.md").unwrap();
    std::fs::write(ws.join("b.md"), "b rules\n@./a.md").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert_eq!(out.matches("a rules").count(), 1);
    assert_eq!(out.matches("b rules").count(), 1);
}

#[test]
#[serial]
fn conditional_rules_are_skipped() {
    let data = tmpdir("data_cond");
    let ws = tmpdir("ws_cond");
    let rules = ws.join(".ava").join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    // 无条件规则：注入。
    std::fs::write(rules.join("general.md"), "general rules").unwrap();
    // 条件规则（paths: frontmatter）：跳过。
    std::fs::write(
        rules.join("frontend.md"),
        "---\npaths:\n  - src/frontend/**\n---\nfrontend rules",
    )
    .unwrap();
    // 条件规则（逗号分隔单行）：跳过。
    std::fs::write(
        rules.join("api.md"),
        "---\npaths: src/api, src/lib/**\n---\napi rules",
    )
    .unwrap();
    // match-all（**）：视为无条件，注入。
    std::fs::write(rules.join("all.md"), "---\npaths: **\n---\nall rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("general rules"));
    assert!(out.contains("all rules"));
    assert!(!out.contains("frontend rules"));
    assert!(!out.contains("api rules"));
}

#[test]
#[serial]
fn conditional_rules_discovered_with_frontmatter_stripped() {
    let data = tmpdir("data_condscan");
    let ws = tmpdir("ws_condscan");
    let rules = ws.join(".ava").join("rules");
    let nested = rules.join("sub");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(
        rules.join("frontend.md"),
        "---\npaths:\n  - src/frontend/**\n---\nfrontend rules body",
    )
    .unwrap();
    std::fs::write(
        nested.join("api.md"),
        "---\npaths: src/api\n---\napi rules body",
    )
    .unwrap();
    // 无条件规则不进条件清单。
    std::fs::write(rules.join("general.md"), "general rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let mut rules = loader.conditional_rules();
    rules.sort_by(|a, b| a.source.cmp(&b.source));
    let sources: Vec<&str> = rules.iter().map(|r| r.source.as_str()).collect();
    assert_eq!(
        sources,
        vec![".ava/rules/frontend.md", ".ava/rules/sub/api.md"]
    );
    let frontend = &rules[0];
    let api = &rules[1];
    assert_eq!(api.patterns, vec!["src/api".to_string()]);
    assert_eq!(api.content, "api rules body");
    assert_eq!(frontend.patterns, vec!["src/frontend".to_string()]);
    assert_eq!(frontend.content, "frontend rules body");
}

#[test]
#[serial]
fn rule_matches_semantics() {
    // 自身与内部内容命中。
    assert!(rule_matches("src/a", "src/a"));
    assert!(rule_matches("src/a", "src/a/b.rs"));
    // 同级不命中。
    assert!(!rule_matches("src/a", "src/ab.rs"));
    // `/**` 已由解析层剥离；`./` 前缀与反斜杠归一。
    assert!(rule_matches("./src/a", "src/a/x.rs"));
    assert!(rule_matches("src\\a", "src/a/x.rs"));
    // 空 pattern（原 match-all）命中一切。
    assert!(rule_matches("", "anything.rs"));
}

#[test]
#[serial]
fn workspace_rule_matcher_matches_relative_absolute_and_glob() {
    let data = tmpdir("data_matcher");
    let ws = tmpdir("ws_matcher");
    let rules = ws.join(".ava").join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(
        rules.join("frontend.md"),
        "---\npaths:\n  - src/frontend/**\n---\nfrontend rules body",
    )
    .unwrap();

    let matcher = WorkspaceRuleMatcher::new(&data, &ws);
    assert!(!matcher.is_empty());
    // 相对路径。
    let hits = matcher.matching_rules(&["src/frontend/App.tsx".to_string()]);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source, ".ava/rules/frontend.md");
    assert_eq!(hits[0].content, "frontend rules body");
    // 绝对路径（工作区内）与 glob 前缀。
    let abs = ws.join("src").join("frontend").join("x.ts");
    let hits = matcher.matching_rules(&[
        abs.to_string_lossy().to_string(),
        "src/frontend/**/*.css".to_string(),
    ]);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, ".ava/rules/frontend.md");
    // 工作区之外与同级目录不命中。
    let hits = matcher.matching_rules(&[
        "C:/definitely/outside/x.rs".to_string(),
        "src/frontendside/x.rs".to_string(),
    ]);
    assert!(hits.is_empty());
}

#[test]
#[serial]
fn parse_frontmatter_paths_variants() {
    // YAML 列表。
    let yaml = "---\npaths:\n  - src/a/**\n  - src/b\n---\nbody";
    assert_eq!(
        parse_frontmatter_paths(yaml),
        Some(vec!["src/a".to_string(), "src/b".to_string()])
    );
    // 逗号分隔单行。
    let inline = "---\npaths: src/a/**, src/b\n---\nbody";
    assert_eq!(
        parse_frontmatter_paths(inline),
        Some(vec!["src/a".to_string(), "src/b".to_string()])
    );
    // match-all → None。
    assert_eq!(parse_frontmatter_paths("---\npaths: **\n---\nbody"), None);
    // 无 frontmatter / 无 paths → None。
    assert_eq!(parse_frontmatter_paths("no frontmatter"), None);
    assert_eq!(parse_frontmatter_paths("---\ntitle: x\n---\nbody"), None);
}

#[test]
#[serial]
fn falls_back_to_claude_md_when_agents_md_missing() {
    let data = tmpdir("data_fb");
    let ws = tmpdir("ws_fb");
    // 全局与项目级均仅有 CLAUDE.md：兜底读取。
    std::fs::write(data.join("CLAUDE.md"), "global claude rules").unwrap();
    std::fs::write(ws.join("CLAUDE.md"), "project claude rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("<global CLAUDE.md>\nglobal claude rules\n</global CLAUDE.md>"));
    assert!(out.contains("<CLAUDE.md>\nproject claude rules\n</CLAUDE.md>"));
    // 顺序：global 在前，project 在后。
    let g = out.find("global claude rules").unwrap();
    let p = out.find("project claude rules").unwrap();
    assert!(g < p);
}

#[test]
#[serial]
fn agents_md_takes_precedence_over_claude_md() {
    let data = tmpdir("data_prec");
    let ws = tmpdir("ws_prec");
    std::fs::write(data.join("AGENTS.md"), "global rules").unwrap();
    std::fs::write(ws.join("AGENTS.md"), "agents rules").unwrap();
    std::fs::write(ws.join("CLAUDE.md"), "claude fallback rules").unwrap();

    let loader = InstructionsLoader::new(&data, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("agents rules"));
    // AGENTS.md 存在时不读取 CLAUDE.md（命中即止）。
    assert!(!out.contains("claude fallback rules"));
}

#[test]
#[serial]
fn ava_dir_only_loaded_from_workspace_root() {
    let parent = tmpdir("ava_parent");
    let ws = parent.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    // 祖先目录的 `.ava/`（AGENTS.md 与 rules）不加载；祖先 AGENTS.md 仍加载。
    std::fs::write(parent.join("AGENTS.md"), "parent rules").unwrap();
    let parent_ava = parent.join(".ava");
    std::fs::create_dir_all(&parent_ava).unwrap();
    std::fs::write(parent_ava.join("AGENTS.md"), "parent ava rules").unwrap();
    let parent_rules = parent_ava.join("rules");
    std::fs::create_dir_all(&parent_rules).unwrap();
    std::fs::write(parent_rules.join("r.md"), "parent rule body").unwrap();
    // 工作区根的 `.ava/rules/` 正常加载。
    let ws_rules = ws.join(".ava").join("rules");
    std::fs::create_dir_all(&ws_rules).unwrap();
    std::fs::write(ws_rules.join("ws.md"), "workspace rule body").unwrap();

    let loader = InstructionsLoader::new(&parent, &ws);
    let out = loader.load().unwrap();
    assert!(out.contains("parent rules"));
    assert!(out.contains("workspace rule body"));
    assert!(!out.contains("parent ava rules"));
    assert!(!out.contains("parent rule body"));
}
