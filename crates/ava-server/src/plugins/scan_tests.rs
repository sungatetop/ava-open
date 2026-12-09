//! `scan` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_scan_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn reads_codex_overlay_manifest() {
    let root = tmp("codex_overlay");
    // 根 plugin.json（Ava 形态）+ .codex-plugin/plugin.json overlay（覆盖 displayName）。
    fs::write(
        root.join("plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"base","id":"com.ava.demo"}"#,
    )
    .unwrap();
    fs::create_dir_all(root.join(".codex-plugin")).unwrap();
    fs::write(
        root.join(".codex-plugin").join("plugin.json"),
        r#"{"interface":{"displayName":"Overlay Demo","logo":"./assets/logo.svg"}}"#,
    )
    .unwrap();
    let meta = load_metadata_from_dir(&root).unwrap();
    assert_eq!(meta.id, "com.ava.demo");
    assert_eq!(meta.display_name.as_deref(), Some("Overlay Demo"));
    assert_eq!(
        meta.interface.as_ref().unwrap().logo.as_deref(),
        Some("./assets/logo.svg")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fallback_id_to_name_at_local() {
    let root = tmp("fallback_id");
    fs::write(
        root.join("plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"x"}"#,
    )
    .unwrap();
    let meta = load_metadata_from_dir(&root).unwrap();
    assert_eq!(meta.id, "demo@local");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scans_manifest_declared_skills() {
    let root = tmp("declared_skills");
    fs::write(
        root.join("plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"x","id":"com.ava.demo","skills":["./skills"]}"#,
    )
    .unwrap();
    fs::create_dir_all(root.join("skills").join("write-code")).unwrap();
    fs::write(
        root.join("skills").join("write-code").join("SKILL.md"),
        "---\nname: Write Code\ndescription: Write code\n---\n\nBody",
    )
    .unwrap();
    let comps = scan_components(&root).unwrap();
    assert_eq!(comps.skills.len(), 1);
    assert_eq!(comps.skills[0].name, "write-code");
    assert_eq!(comps.skills[0].title.as_deref(), Some("Write Code"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scans_manifest_declared_mcp_file() {
    let root = tmp("declared_mcp");
    fs::write(
        root.join("plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"x","id":"com.ava.demo","mcpServers":"./.mcp.json"}"#,
    )
    .unwrap();
    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"github":{"transport":"http","command":"https://github.com/mcp"}}}"#,
    )
    .unwrap();
    let comps = scan_components(&root).unwrap();
    assert_eq!(comps.mcp_servers.len(), 1);
    assert_eq!(comps.mcp_servers[0].name, "github");
    assert_eq!(comps.mcp_servers[0].transport, "http");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scans_default_app_json() {
    let root = tmp("default_app");
    fs::write(
        root.join("plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"x","id":"com.ava.demo"}"#,
    )
    .unwrap();
    fs::write(
        root.join(".app.json"),
        r#"{"apps":{"hubspot":{"id":"connector_hubspot","category":"sales"},"bad":{"id":""}}}"#,
    )
    .unwrap();
    let comps = scan_components(&root).unwrap();
    assert_eq!(comps.apps.len(), 1);
    assert_eq!(comps.apps[0].name, "hubspot");
    assert_eq!(comps.apps[0].connector_id, "connector_hubspot");
    assert_eq!(comps.apps[0].category.as_deref(), Some("sales"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scans_manifest_declared_app_path() {
    let root = tmp("declared_app");
    fs::write(
        root.join("plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"x","id":"com.ava.demo","apps":"./.apps.json"}"#,
    )
    .unwrap();
    fs::write(
        root.join(".apps.json"),
        r#"{"apps":{"linear":{"id":"connector_linear"}}}"#,
    )
    .unwrap();
    let comps = scan_components(&root).unwrap();
    assert_eq!(comps.apps.len(), 1);
    assert_eq!(comps.apps[0].name, "linear");
    assert_eq!(comps.apps[0].connector_id, "connector_linear");
    let _ = fs::remove_dir_all(&root);
}
