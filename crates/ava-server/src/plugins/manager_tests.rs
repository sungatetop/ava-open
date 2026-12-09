//! `manager` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::fs;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_plugin_mgr_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 指向真实内置插件源（`ava-app/src-tauri/resources/builtin_plugins`），
/// 供广场扫描测试使用（模拟 ava-app 已把内置插件播种到全局目录）。
fn real_builtin_plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("ava-app")
        .join("src-tauri")
        .join("resources")
        .join("builtin_plugins")
}

/// 把内置插件源目录整体复制到目标全局目录。
fn copy_builtin_plugins_into(global_dir: &Path) {
    let src = real_builtin_plugins_dir();
    fs::create_dir_all(global_dir).unwrap();
    for entry in fs::read_dir(&src).unwrap().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        copy_dir_all(&path, &global_dir.join(entry.file_name())).unwrap();
    }
}

fn write_plugin(dir: &Path) {
    fs::create_dir_all(dir.join("skills").join("academic-writing")).unwrap();
    fs::write(
        dir.join("plugin.json"),
        r#"{
          "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
          "name": "test-plugin",
          "version": "0.1.0",
          "description": "A test plugin",
          "author": { "name": "Ava" },
          "license": "MIT",
          "keywords": ["test"],
          "id": "com.ava.test-plugin",
          "displayName": "Test Plugin"
        }"#,
    )
    .unwrap();
    fs::write(dir.join("PLUGIN.md"), "# Test Plugin\n\nDocs").unwrap();
    fs::write(
        dir.join("skills").join("academic-writing").join("SKILL.md"),
        "---\nname: Academic Writing\ndescription: Write academic papers\n---\n\n# Body",
    )
    .unwrap();
}

#[test]
#[serial]
fn install_list_enable_uninstall() {
    let root = tmp("mgr");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    write_plugin(&src);
    let mgr = PluginManager::new(&root, &ws);

    let info = mgr.install(&src, "global").unwrap();
    assert_eq!(info.id, "com.ava.test-plugin");
    assert_eq!(info.name, "test-plugin");
    assert_eq!(info.components.skills.len(), 1);
    assert_eq!(info.components.skills[0].name, "academic-writing");
    assert_eq!(
        info.components.skills[0].title.as_deref(),
        Some("Academic Writing")
    );

    let list = mgr.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].scope, "global");

    mgr.set_enabled(&info.id, true).unwrap();
    assert!(mgr.get(&info.id).unwrap().enabled);

    let doc = mgr.read_document(&info.id).unwrap();
    assert!(doc.contains("Test Plugin"));

    mgr.uninstall(&info.id).unwrap();
    assert!(mgr.get(&info.id).is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn context_for_enabled_plugin() {
    let root = tmp("ctx");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    write_plugin(&src);
    let mgr = PluginManager::new(&root, &ws);
    let info = mgr.install(&src, "global").unwrap();
    mgr.set_enabled(&info.id, true).unwrap();

    let ctx = mgr.context_for(&info.id).unwrap();
    assert_eq!(ctx.id, "com.ava.test-plugin");
    assert_eq!(ctx.name, "Test Plugin");
    assert!(ctx.path.is_dir());
    assert!(ctx.doc_path.is_some());
    assert_eq!(ctx.skills.len(), 1);
    assert_eq!(ctx.skills[0].name, "academic-writing");
    assert_eq!(ctx.mcp_servers.len(), 0);
    assert!(ctx.agents.is_empty());
    assert!(ctx.resources.is_empty());

    // 禁用后返回 None。
    mgr.set_enabled(&info.id, false).unwrap();
    assert!(mgr.context_for(&info.id).is_none());
    // 未知插件返回 None。
    assert!(mgr.context_for("no-such").is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn scans_builtin_plugins() {
    let root = tmp("builtin");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    // 模拟 ava-app 已把内置插件播种到全局用户数据目录。
    copy_builtin_plugins_into(&root.join("plugins"));
    let mgr = PluginManager::new(&root, &ws);
    let builtins = mgr.list_builtin();
    assert_eq!(builtins.len(), 6, "expected 6 builtin plugins");
    let names: Vec<&str> = builtins.iter().map(|p| p.name.as_str()).collect();
    for expected in [
        "academic-research-plugin",
        "ai-product-explorer",
        "code-review-plugin",
        "data-analysis-plugin",
        "finance-research-plugin-zh",
        "hooks-demo",
    ] {
        assert!(
            names.contains(&expected),
            "missing builtin plugin {expected}"
        );
    }
    // ai-product-explorer 含 agents 组件
    let explorer = builtins
        .iter()
        .find(|p| p.name == "ai-product-explorer")
        .unwrap();
    assert!(!explorer.components.agents.is_empty());

    // hooks-demo 的 hooks/hooks.json 可解析为非空 HooksConfig（含演示事件）。
    // list 以 DB 状态行为准：播种副本须先安装再启用（set_enabled 仅 UPDATE）。
    for info in &builtins {
        let installed = mgr.install_builtin(&info.name, "workspace").unwrap();
        mgr.set_enabled(&installed.id, true).unwrap();
    }
    let hooks = mgr.enabled_hooks_config();
    assert!(hooks.contains_key(&ava_harness::hooks::HookEvent::SessionStart));
    assert!(hooks.contains_key(&ava_harness::hooks::HookEvent::UserPromptSubmit));
    assert!(hooks.contains_key(&ava_harness::hooks::HookEvent::PreToolUse));
    assert!(hooks.contains_key(&ava_harness::hooks::HookEvent::PostToolUse));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn installs_builtin_from_global_copy() {
    let root = tmp("install");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    // 模拟 ava-app 已把内置插件播种到全局用户数据目录。
    copy_builtin_plugins_into(&root.join("plugins"));
    let mgr = PluginManager::new(&root, &ws);
    // 从全局副本安装内置插件到工作区 scope（按插件名匹配，而非目录名）。
    let info = mgr
        .install_builtin("code-review-plugin", "workspace")
        .unwrap();
    assert_eq!(info.id, "com.ava.code-review");
    assert_eq!(info.scope, "workspace");
    assert!(ws
        .join(".ava")
        .join("plugins")
        .join("code-review-plugin")
        .join("plugin.json")
        .is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn install_claims_seed_dir_when_dir_name_differs() {
    let root = tmp("claim_seed");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    // 播种副本目录名 ≠ plugin.json name（历史形态：目录 `academic-research`、
    // 插件名 `academic-research-plugin`）。
    let seed = root.join("plugins").join("seed-dir-name");
    write_plugin(&seed);
    let mgr = PluginManager::new(&root, &ws);

    let info = mgr.install_builtin("test-plugin", "global").unwrap();
    assert_eq!(info.id, "com.ava.test-plugin");

    // 播种目录被原地认领（rename 归一化），不得复制出第二份同 id 目录。
    assert!(!seed.exists(), "seed dir should be claimed by rename");
    assert!(
        root.join("plugins")
            .join("test-plugin")
            .join("plugin.json")
            .is_file(),
        "claimed dir should use manifest name"
    );
    assert_eq!(mgr.list().len(), 1, "same-id dirs must not duplicate");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn list_dedups_dirs_sharing_plugin_id() {
    let root = tmp("dedup_id");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    write_plugin(&src);
    let mgr = PluginManager::new(&root, &ws);
    mgr.install(&src, "global").unwrap();

    // 模拟历史脏数据：残留的播种副本目录（目录名 ≠ 插件名）与安装产物并存。
    let legacy = root.join("plugins").join("legacy-seed-copy");
    copy_dir_all(&src, &legacy).unwrap();
    assert_eq!(mgr.list().len(), 1, "same-id dirs must dedup");

    // 去重时优先保留目录名 == 插件名的规范安装目录。
    assert_eq!(mgr.list()[0].name, "test-plugin");
    let doc = mgr.read_document("com.ava.test-plugin");
    assert!(doc.is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn enabled_plugin_skill_dirs_follow_enablement() {
    let root = tmp("skill_dirs");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    write_plugin(&src);
    let mgr = PluginManager::new(&root, &ws);
    let info = mgr.install(&src, "global").unwrap();

    // 刚安装（DB enabled=0，未启用）→ 无技能目录。
    assert!(mgr.enabled_plugin_skill_dirs().is_empty());

    // 启用后 → 收集 `<plugin>/skills` 目录。
    mgr.set_enabled(&info.id, true).unwrap();
    let dirs = mgr.enabled_plugin_skill_dirs();
    assert_eq!(dirs.len(), 1);
    assert_eq!(
        dirs[0],
        root.join("plugins").join("test-plugin").join("skills")
    );

    // 禁用后 → 再次为空。
    mgr.set_enabled(&info.id, false).unwrap();
    assert!(mgr.enabled_plugin_skill_dirs().is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn mcp_policy_disables_server() {
    let root = tmp("policy_dis");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("plugin.json"),
        r#"{"name":"mcp-plugin","version":"1.0.0","description":"x","id":"com.ava.mcp-plugin"}"#,
    )
    .unwrap();
    fs::write(
        src.join("mcp.json"),
        r#"{"mcpServers":{"github":{"transport":"http","command":"https://github.com/mcp"}}}"#,
    )
    .unwrap();
    let mgr = PluginManager::new(&root, &ws);
    let info = mgr.install(&src, "global").unwrap();
    mgr.set_enabled(&info.id, true).unwrap();

    // 未配置策略：server 装配。
    assert_eq!(mgr.enabled_plugin_mcp_servers().len(), 1);

    // 配置策略禁用该 server：不再装配。
    mgr.set_config(
        &info.id,
        serde_json::json!({"mcp_policies": {"github": {"enabled": false}}}),
    )
    .unwrap();
    assert_eq!(mgr.enabled_plugin_mcp_servers().len(), 0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn stdio_mcp_relative_args_resolve_to_plugin_dir() {
    let root = tmp("stdio_rel");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("plugin.json"),
        r#"{"name":"stdio-plugin","version":"1.0.0","description":"x","id":"com.ava.stdio-plugin"}"#,
    )
    .unwrap();
    fs::write(
        src.join("mcp.json"),
        r#"{"mcpServers":{"demo":{"transport":"stdio","command":"node","args":["./mcp/server.mjs"]}}}"#,
    )
    .unwrap();
    fs::create_dir_all(src.join("mcp")).unwrap();
    fs::write(src.join("mcp").join("server.mjs"), "// demo").unwrap();
    let mgr = PluginManager::new(&root, &ws);
    let info = mgr.install(&src, "global").unwrap();
    mgr.set_enabled(&info.id, true).unwrap();

    let defs = mgr.enabled_plugin_mcp_servers();
    assert_eq!(defs.len(), 1);
    // `./` 前缀参数解析为安装后插件目录下的绝对路径（安装目录 ≠ 源目录）。
    let installed_dir = mgr.find_plugin_dir("stdio-plugin").unwrap();
    assert_eq!(defs[0].command.as_deref(), Some("node"));
    assert_eq!(
        defs[0].args[0],
        installed_dir
            .join("mcp")
            .join("server.mjs")
            .to_string_lossy()
            .into_owned()
    );
    // 运行时命名解析同样应用相对路径解析。
    let def = mgr
        .enabled_plugin_mcp_def_for("plugin_stdio-plugin_demo")
        .unwrap();
    assert_eq!(def.args[0], defs[0].args[0]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn mcp_policy_filters_tools() {
    let root = tmp("policy_tools");
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let src = root.join("src_plugin");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("plugin.json"),
        r#"{"name":"mcp-plugin2","version":"1.0.0","description":"x","id":"com.ava.mcp-plugin2"}"#,
    )
    .unwrap();
    fs::write(
        src.join("mcp.json"),
        r#"{"mcpServers":{"github":{"transport":"http","command":"https://github.com/mcp"}}}"#,
    )
    .unwrap();
    let mgr = PluginManager::new(&root, &ws);
    let info = mgr.install(&src, "global").unwrap();
    mgr.set_enabled(&info.id, true).unwrap();

    // 白名单收紧到 ["list_issues"]。
    mgr.set_config(
        &info.id,
        serde_json::json!({"mcp_policies": {"github": {"enabledTools": ["list_issues"]}}}),
    )
    .unwrap();
    let servers = mgr.enabled_plugin_mcp_servers();
    assert_eq!(servers.len(), 1);
    assert_eq!(
        servers[0].include_tools.as_deref(),
        Some(&["list_issues".to_string()][..])
    );

    // 黑名单追加。
    mgr.set_config(
        &info.id,
        serde_json::json!({"mcp_policies": {"github": {"disabledTools": ["delete_repo"]}}}),
    )
    .unwrap();
    let servers = mgr.enabled_plugin_mcp_servers();
    assert_eq!(
        servers[0].exclude_tools.as_deref(),
        Some(&["delete_repo".to_string()][..])
    );
    let _ = fs::remove_dir_all(&root);
}
