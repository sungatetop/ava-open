//! `manager` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_skill_mgr_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_skill(root: &Path, name: &str, desc: &str, body: &str) {
    let dir = root.join(".ava").join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {desc}\n---\n\n{body}"),
    )
    .unwrap();
}

#[test]
fn loader_discovers_and_catalogs() {
    let root = tmp("loader");
    make_skill(&root, "review", "Review code.", "You are a reviewer.");
    make_skill(&root, "pdf", "Make PDFs.", "Make pdfs.");
    let loader = SkillLoader::new(vec![root.join(".ava").join("skills")]);
    assert_eq!(loader.names(), vec!["pdf".to_string(), "review".to_string()]);
    let cat = loader.catalog();
    assert_eq!(cat.len(), 2);
    assert!(cat.iter().any(|e| e.name == "review" && e.description == "Review code."));
}

#[test]
fn loader_rescan_picks_up_new_skill() {
    let root = tmp("rescan");
    let dir = root.join(".ava").join("skills");
    let mut loader = SkillLoader::new(vec![dir]);
    assert!(loader.get("new").is_none());
    make_skill(&root, "new", "New skill.", "body");
    loader.rescan();
    assert!(loader.get("new").is_some());
}

#[test]
fn loader_snapshot_cache_skips_unchanged_dir() {
    let root = tmp("snapshot");
    let dir = root.join(".ava").join("skills");
    make_skill(&root, "a", "A.", "body a");
    let mut loader = SkillLoader::new(vec![dir.clone()]);
    assert!(loader.get("a").is_some());
    let fp_before = loader.fingerprints.get(&dir).copied();

    // 未变更：rescan 后指纹不变（快照缓存命中，仍能取到技能）。
    loader.rescan();
    assert_eq!(loader.fingerprints.get(&dir).copied(), fp_before);
    assert!(loader.get("a").is_some());

    // 新增技能：指纹变化 → 重新扫描拾取。
    make_skill(&root, "b", "B.", "body b");
    loader.rescan();
    assert!(loader.get("b").is_some());
    assert_ne!(loader.fingerprints.get(&dir).copied(), fp_before);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn loader_set_dirs_replaces_dir_set() {
    let root = tmp("set_dirs");
    let base = root.join(".ava").join("skills");
    make_skill(&root, "base", "Base skill.", "body");
    // 插件技能目录：`<plugin>/skills/<name>/SKILL.md`。
    let plugin_skills = root.join("plugin-a").join("skills");
    std::fs::create_dir_all(plugin_skills.join("p-skill")).unwrap();
    std::fs::write(
        plugin_skills.join("p-skill").join("SKILL.md"),
        "---\nname: p-skill\ndescription: Plugin skill.\n---\n\nbody",
    )
    .unwrap();

    let mut loader = SkillLoader::new(vec![base.clone()]);
    assert!(loader.get("base").is_some());
    assert!(loader.get("p-skill").is_none());

    // 并入插件技能目录 → 新技能可见，旧技能保留。
    loader.set_dirs(vec![base.clone(), plugin_skills.clone()]);
    assert!(loader.get("base").is_some());
    assert!(loader.get("p-skill").is_some());

    // 移除插件技能目录 → 其技能整体失效（目录集合变更走全量重建）。
    loader.set_dirs(vec![base]);
    assert!(loader.get("base").is_some());
    assert!(loader.get("p-skill").is_none());
    assert!(!loader.fingerprints.contains_key(&plugin_skills));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn loader_search_index_supports_retrieval() {
    let root = tmp("search");
    let dir = root.join(".ava").join("skills");
    std::fs::create_dir_all(dir.join("code-review")).unwrap();
    std::fs::write(
        dir.join("code-review").join("SKILL.md"),
        "---\nname: code-review\ndescription: Review code for issues.\nwhen-to-use: Use when reviewing code\n---\nbody",
    )
    .unwrap();
    make_skill(&root, "pdf", "Make PDFs.", "body");
    let loader = SkillLoader::new(vec![dir]);

    let index = loader.search_index();
    assert_eq!(index.len(), 2);
    let results = crate::skills::search::search_skills("review code", &index, 5);
    assert!(!results.is_empty());
    assert_eq!(results[0].name, "code-review");
    assert!(results[0].score >= 0.75);
    // 确定性：两次构建的索引打分一致。
    let again = loader.search_index();
    let r1 = crate::skills::search::search_skills("review code", &index, 5);
    let r2 = crate::skills::search::search_skills("review code", &again, 5);
    assert_eq!(r1, r2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn store_finds_codex_agents_skills_dir() {
    let root = tmp("agents_dir");
    let global = root.join("global-skills");
    let store = SkillStore::new(global, root.join("settings.json"));

    // 技能仅存在于 `.agents/skills`（跨工具约定目录）：find 解析为项目 scope。
    let agents_skill = root.join(".agents").join("skills").join("codex-skill");
    std::fs::create_dir_all(&agents_skill).unwrap();
    std::fs::write(
        agents_skill.join("SKILL.md"),
        "---\nname: codex-skill\ndescription: d\n---\n\nbody",
    )
    .unwrap();
    let (found, scope) = store.find("codex-skill", Some(&root)).unwrap();
    assert_eq!(scope, SkillScope::Project);
    assert_eq!(found, agents_skill);

    // 同名并存时原生 `.ava/skills` 优先。
    make_skill(&root, "codex-skill", "native", "native body");
    let (found, scope) = store.find("codex-skill", Some(&root)).unwrap();
    assert_eq!(scope, SkillScope::Project);
    assert!(found.starts_with(root.join(".ava").join("skills")));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn store_create_find_update_delete() {
    let root = tmp("store");
    let global = root.join("global-skills");
    let store = SkillStore::new(global, root.join("skills-settings.json"));

    let (folder, scope) = store
        .create("fmt", "Format files.", "Format all files.", SkillScope::Global, None)
        .unwrap();
    assert_eq!(scope, SkillScope::Global);
    assert!(folder.join("SKILL.md").is_file());

    let (found, _) = store.find("fmt", None).unwrap();
    assert_eq!(found, folder);

    store.update("fmt", Some("Reformat."), None, None).unwrap();
    let parsed = parse_skill(&folder.join("SKILL.md")).unwrap();
    assert_eq!(parsed.description, "Reformat.");

    store.delete("fmt", None).unwrap();
    assert!(store.find("fmt", None).is_err());
}

#[test]
fn store_project_scope_and_validate_name() {
    let root = tmp("scope");
    let global = root.join("global-skills");
    let store = SkillStore::new(global, root.join("settings.json"));

    assert!(SkillStore::validate_name("../evil").is_err());
    assert!(SkillStore::validate_name("a/b").is_err());
    assert_eq!(SkillStore::validate_name("ok-name_1").unwrap(), "ok-name_1");

    let (folder, scope) = store
        .create("p1", "d", "i", SkillScope::Project, Some(&root))
        .unwrap();
    assert_eq!(scope, SkillScope::Project);
    assert!(folder.starts_with(root.join(".ava").join("skills")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn store_enable_disable_persists() {
    let root = tmp("enable");
    let global = root.join("global-skills");
    let store = SkillStore::new(global, root.join("settings.json"));
    store.create("x", "d", "i", SkillScope::Global, None).unwrap();

    assert!(store.disabled_names().is_empty());
    store.set_enabled("x", false).unwrap();
    assert!(store.disabled_names().contains("x"));
    store.set_enabled("x", true).unwrap();
    assert!(!store.disabled_names().contains("x"));
    let _ = std::fs::remove_dir_all(&root);
}
