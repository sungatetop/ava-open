//! `skills` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::fs;

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_skills_mgr_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn create_list_get_enable_delete() {
    let root = tmp("mgr");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let mgr = SkillsManager::new(&root, &ws);

    mgr.create("fmt", "Format files.", "Format all files.", "global")
        .unwrap();
    let list = mgr.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "fmt");
    assert_eq!(list[0]["scope"], "global");
    assert_eq!(list[0]["enabled"], true);

    let detail = mgr.get("fmt").unwrap();
    assert_eq!(detail["instructions"], "Format all files.");

    mgr.set_enabled("fmt", false).unwrap();
    let list = mgr.list();
    assert_eq!(list[0]["enabled"], false);

    mgr.delete("fmt").unwrap();
    assert!(mgr.get("fmt").is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn rejects_invalid_name() {
    let root = tmp("invalid");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let mgr = SkillsManager::new(&root, &ws);
    assert!(mgr.create("../evil", "d", "i", "global").is_err());
    assert!(mgr.create("ok", "d", "", "global").is_err());
    assert!(mgr.create("ok", "d", "i", "badscope").is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn allow_gate_excludes_disabled() {
    let root = tmp("gate");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let mgr = SkillsManager::new(&root, &ws);
    mgr.create("fmt", "Format files.", "Format all files.", "global")
        .unwrap();
    mgr.create("gen", "Generate.", "Generate.", "global")
        .unwrap();

    let gate = mgr.allow_gate().unwrap();
    // 初始：全部允许。
    assert!(gate().contains("fmt"));
    assert!(gate().contains("gen"));

    // 禁用 fmt → 门控实时排除。
    mgr.set_enabled("fmt", false).unwrap();
    assert!(!gate().contains("fmt"));
    assert!(gate().contains("gen"));

    // 重新启用 → 恢复。
    mgr.set_enabled("fmt", true).unwrap();
    assert!(gate().contains("fmt"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn plugin_skill_dirs_enter_catalog_and_gate() {
    let root = tmp("plugin_skills");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let mgr = SkillsManager::new(&root, &ws);

    // 模拟启用插件的技能目录：`<plugin>/skills/<name>/SKILL.md`。
    let plugin_skills = root.join("plugins").join("demo-plugin").join("skills");
    fs::create_dir_all(plugin_skills.join("academic-writing")).unwrap();
    fs::write(
        plugin_skills.join("academic-writing").join("SKILL.md"),
        "---\nname: academic-writing\ndescription: Write academic papers\n---\n\nBody",
    )
    .unwrap();

    // 未同步前不可见。
    assert!(mgr.get("academic-writing").is_none());

    // 同步后：进入目录/详情，scope 标记为 plugin，门控允许。
    mgr.set_plugin_dirs(vec![plugin_skills]);
    let entry = mgr
        .list()
        .into_iter()
        .find(|s| s["name"] == "academic-writing")
        .unwrap();
    assert_eq!(entry["scope"], "plugin");
    assert_eq!(entry["enabled"], true);
    let detail = mgr.get("academic-writing").unwrap();
    assert_eq!(detail["instructions"], "Body");
    assert!(mgr.allow_gate().unwrap()().contains("academic-writing"));

    // 门控禁用同样生效（skills-settings.json 按名禁用）。
    mgr.set_enabled("academic-writing", false).unwrap();
    assert!(!mgr.allow_gate().unwrap()().contains("academic-writing"));

    // 同步空集（插件禁用/卸载）→ 技能整体失效。
    mgr.set_plugin_dirs(Vec::new());
    assert!(mgr.get("academic-writing").is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn workspace_agents_skills_discovered_as_project() {
    let root = tmp("agents_ws");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();

    // Codex 约定：`<workspace>/.agents/skills/<name>/SKILL.md`。
    let agents_skill = ws.join(".agents").join("skills").join("repo-skill");
    fs::create_dir_all(&agents_skill).unwrap();
    fs::write(
        agents_skill.join("SKILL.md"),
        "---\nname: repo-skill\ndescription: Repo skill.\n---\n\nRepo body",
    )
    .unwrap();

    let mgr = SkillsManager::new(&root, &ws);
    let entry = mgr
        .list()
        .into_iter()
        .find(|s| s["name"] == "repo-skill")
        .expect(".agents/skills 技能应被发现");
    assert_eq!(entry["scope"], "project");
    assert_eq!(entry["enabled"], true);
    let detail = mgr.get("repo-skill").unwrap();
    assert_eq!(detail["instructions"], "Repo body");
    assert!(mgr.allow_gate().unwrap()().contains("repo-skill"));

    // 同名并存：原生 `.ava/skills` 覆盖 `.agents/skills`（loader 后扫者优先）。
    mgr.create("repo-skill", "Native.", "Native body", "project")
        .unwrap();
    let detail = mgr.get("repo-skill").unwrap();
    assert_eq!(detail["instructions"], "Native body");

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn base_skill_wins_over_plugin_skill() {
    let root = tmp("plugin_conflict");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let mgr = SkillsManager::new(&root, &ws);
    mgr.create("fmt", "User own fmt.", "user body", "global")
        .unwrap();

    let plugin_skills = root.join("plugins").join("p").join("skills");
    fs::create_dir_all(plugin_skills.join("fmt")).unwrap();
    fs::write(
        plugin_skills.join("fmt").join("SKILL.md"),
        "---\nname: fmt\ndescription: Plugin fmt\n---\n\nplugin body",
    )
    .unwrap();

    mgr.set_plugin_dirs(vec![plugin_skills]);
    // 同名冲突：用户自有（基础目录）技能优先。
    let detail = mgr.get("fmt").unwrap();
    assert_eq!(detail["instructions"], "user body");
    assert_eq!(detail["scope"], "global");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn import_archive_installs_zip_skill() {
    use std::io::Write as _;
    let root = tmp("import");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let mgr = SkillsManager::new(&root, &ws);

    // 构造 agentskills 规范打包：顶层目录含 SKILL.md（name/description 必填）+ 资源。
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        w.start_file(
            "demo-import/SKILL.md",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        w.write_all(b"---\nname: demo-import\ndescription: Imported skill.\n---\n\nDo demo.")
            .unwrap();
        w.start_file(
            "demo-import/scripts/run.py",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        w.write_all(b"print('ok')").unwrap();
        w.finish().unwrap();
    }
    let bytes = buf.into_inner();

    mgr.import_archive(&bytes, "global").unwrap();
    let detail = mgr.get("demo-import").unwrap();
    assert_eq!(detail["scope"], "global");
    assert_eq!(detail["enabled"], true);
    assert_eq!(detail["instructions"], "Do demo.");
    assert!(root
        .join("skills")
        .join("demo-import")
        .join("scripts")
        .join("run.py")
        .is_file());

    // 同名重复导入报错；非法包报错。
    assert!(mgr.import_archive(&bytes, "global").is_err());
    assert!(mgr.import_archive(b"not a zip", "global").is_err());
    // 非法 scope。
    assert!(mgr.import_archive(&bytes, "bad").is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn square_lists_and_installs_builtin() {
    let root = tmp("square");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();

    // 内置技能由 ava-app 播种到全局用户数据目录，广场直接读取该约定目录。
    let global = root.join("skills");
    let demo = global.join("demo");
    fs::create_dir_all(&demo).unwrap();
    fs::write(
        demo.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo skill.\nversion: 1.0.0\nauthor: ava\ncategory: dev-programming\nlicense: MIT\n---\n\nDo demo.",
    )
    .unwrap();
    // 无关文件不得进入广场。
    fs::write(global.join("README.txt"), "ignore me").unwrap();

    let mgr = SkillsManager::new(&root, &ws);
    let square = mgr.list_square();
    assert_eq!(square.len(), 1);
    // 模型对齐 SkillHub：slug 为安装键，displayName/summary 为展示字段。
    let item = &square[0];
    assert_eq!(item["slug"], "demo");
    assert_eq!(item["name"], "demo");
    // frontmatter name 缺省语义：与目录名一致时 displayName 回退为 slug。
    assert_eq!(item["displayName"], "demo");
    assert_eq!(item["summary"], "Demo skill.");
    assert_eq!(item["description"], "Demo skill.");
    assert_eq!(item["version"], "1.0.0");
    assert_eq!(item["author"], "ava");
    assert_eq!(item["category"], "dev-programming");
    assert_eq!(item["license"], "MIT");
    assert_eq!(item["iconUrl"], serde_json::Value::Null);
    assert_eq!(item["source"], "local");
    assert_eq!(item["namespace"], serde_json::Value::Null);
    assert_eq!(item["installed"], true);
    assert_eq!(item["enabled"], true);
    assert!(item["updatedAt"].as_u64().unwrap_or(0) > 0);

    // 安装到项目 scope（从全局副本复制到工作区）。
    mgr.install_square("demo", "project").unwrap();
    let list = mgr.list();
    assert!(list
        .iter()
        .any(|s| s["name"] == "demo" && s["scope"] == "project" && s["enabled"] == true));
    assert!(ws
        .join(".ava")
        .join("skills")
        .join("demo")
        .join("SKILL.md")
        .is_file());

    // 重复安装到同一 scope 报错。
    assert!(mgr.install_square("demo", "project").is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn square_includes_workspace_source() {
    let root = tmp("square_ws");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();

    // 仅存在于工作区 `.ava/skills` 的技能也应出现在广场，并可安装到全局。
    // frontmatter name 与目录名不同：displayName 取 frontmatter name（SkillHub 语义），
    // slug/安装键仍为目录名。
    let ws_skill = ws.join(".ava").join("skills").join("ws-only");
    fs::create_dir_all(&ws_skill).unwrap();
    fs::write(
        ws_skill.join("SKILL.md"),
        "---\nname: Workspace Only\ndescription: Workspace only.\nversion: 0.1.0\nauthor: dev\ncategory: office-efficiency\n---\n\nDo it.",
    )
    .unwrap();

    let mgr = SkillsManager::new(&root, &ws);
    let square = mgr.list_square();
    assert_eq!(square.len(), 1);
    assert_eq!(square[0]["slug"], "ws-only");
    assert_eq!(square[0]["name"], "ws-only");
    assert_eq!(square[0]["displayName"], "Workspace Only");
    assert_eq!(square[0]["category"], "office-efficiency");

    mgr.install_square("ws-only", "global").unwrap();
    assert!(root
        .join("skills")
        .join("ws-only")
        .join("SKILL.md")
        .is_file());

    let _ = fs::remove_dir_all(&root);
}
