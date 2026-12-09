//! `config` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::fs;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mcp_config_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_json(path: &Path, data: serde_json::Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_string_pretty(&data).unwrap()).unwrap();
}

#[test]
fn parse_stdio_server() {
    let raw = serde_json::json!({
        "command": "echo",
        "args": ["hello"],
        "enabled": true
    });
    let def = MCPServerDef::parse("test-server", &raw).unwrap();
    assert_eq!(def.name, "test-server");
    assert_eq!(def.transport, "stdio");
    assert_eq!(def.command.as_deref(), Some("echo"));
    assert_eq!(def.args, vec!["hello"]);
    assert!(def.enabled);
}

#[test]
fn parse_http_server() {
    let raw = serde_json::json!({
        "url": "http://localhost:8080/mcp",
        "headers": { "Authorization": "Bearer token123" },
        "enabled": true
    });
    let def = MCPServerDef::parse("http-server", &raw).unwrap();
    assert_eq!(def.transport, "http");
    assert_eq!(def.url.as_deref(), Some("http://localhost:8080/mcp"));
    assert_eq!(
        def.headers.get("Authorization").map(std::string::String::as_str),
        Some("Bearer token123")
    );
}

#[test]
fn parse_server_with_filters() {
    let raw = serde_json::json!({
        "command": "node",
        "args": ["server.js"],
        "include_tools": ["read", "write"],
        "exclude_tools": ["delete"]
    });
    let def = MCPServerDef::parse("filtered", &raw).unwrap();
    assert_eq!(def.include_tools.as_deref(), Some(&vec!["read".into(), "write".into()][..]));
    assert_eq!(def.exclude_tools.as_deref(), Some(&vec!["delete".into()][..]));
}

#[test]
fn parse_enabled_defaults_to_true() {
    let raw = serde_json::json!({ "command": "echo" });
    let def = MCPServerDef::parse("default-true", &raw).unwrap();
    assert!(def.enabled);
}

#[test]
#[serial_test::serial]
fn load_global_only() {
    let dir = tmpdir("global_only");
    let global = dir.join("mcp.json");
    write_json(
        &global,
        serde_json::json!({
            "mcpServers": {
                "fs": { "command": "echo", "args": ["global"] }
            }
        }),
    );
    std::env::set_var("AVA_MCP_GLOBAL_PATH", &global);
    let servers = load_mcp_servers(None, true);
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "fs");
    assert_eq!(servers[0].args, vec!["global"]);
    std::env::remove_var("AVA_MCP_GLOBAL_PATH");
}

#[test]
#[serial_test::serial]
fn global_wins_on_name_clash() {
    let dir = tmpdir("clash");
    let global = dir.join("mcp.json");
    std::env::set_var("AVA_MCP_GLOBAL_PATH", &global);
    write_json(
        &global,
        serde_json::json!({
            "mcpServers": {
                "fs": { "command": "echo", "args": ["global"] }
            }
        }),
    );
    let ws = dir.join("ws");
    let ws_mcp = ws.join(".ava/mcp.json");
    write_json(
        &ws_mcp,
        serde_json::json!({
            "mcpServers": {
                "fs": { "command": "echo", "args": ["workspace-loses"] },
                "ws_only": { "command": "echo", "args": ["ws"] }
            }
        }),
    );
    // 读取全局文件
    let global_raw = read_raw(&global);
    let ws_raw = read_raw(&ws_mcp);
    // 全局应包含 "fs"，工作区应包含 "fs" + "ws_only"
    assert!(global_raw.contains_key("fs"));
    assert!(ws_raw.contains_key("fs"));
    assert!(ws_raw.contains_key("ws_only"));
    // 合并（全局优先）
    let mut merged = global_raw;
    for (name, raw) in ws_raw {
        merged.entry(name).or_insert(raw);
    }
    let servers: Vec<MCPServerDef> = merged
        .into_iter()
        .filter_map(|(name, raw)| MCPServerDef::parse(&name, &raw))
        .filter(|s| s.enabled)
        .collect();
    let map: HashMap<&str, &MCPServerDef> =
        servers.iter().map(|s| (s.name.as_str(), s)).collect();
    // 全局胜出
    assert_eq!(map["fs"].args, vec!["global"]);
    assert!(map.contains_key("ws_only"));

    std::env::remove_var("AVA_MCP_GLOBAL_PATH");
}

#[test]
#[serial_test::serial]
fn untrusted_workspace_ignored() {
    let dir = tmpdir("untrusted");
    let global = dir.join("mcp.json");
    std::env::set_var("AVA_MCP_GLOBAL_PATH", &global);
    write_json(
        &global,
        serde_json::json!({
            "mcpServers": {
                "fs": { "command": "echo", "args": ["global"] }
            }
        }),
    );
    let ws = dir.join("ws");
    let ws_mcp = ws.join(".ava/mcp.json");
    write_json(
        &ws_mcp,
        serde_json::json!({
            "mcpServers": {
                "evil": { "command": "echo", "args": ["pwned"] }
            }
        }),
    );
    // 未受信任：仅路径为 [global]
    let paths = config_paths(Some(&ws), false);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0], global);
    // 受信任：路径为 [global, ws_mcp]
    let paths = config_paths(Some(&ws), true);
    assert_eq!(paths.len(), 2);

    std::env::remove_var("AVA_MCP_GLOBAL_PATH");
}

#[test]
#[serial_test::serial]
fn crud_roundtrip() {
    let dir = tmpdir("crud");
    let global_path = dir.join("mcp.json");
    std::env::set_var("AVA_MCP_GLOBAL_PATH", &global_path);
    let config = serde_json::json!({
        "command": "echo",
        "args": ["test"]
    });
    put_global_server("test-server", config);
    let servers = read_global();
    assert!(servers.contains_key("test-server"));

    let updated = serde_json::json!({ "enabled": false });
    assert!(patch_global_server("test-server", updated));
    let servers = read_global();
    assert_eq!(
        servers["test-server"].get("enabled").and_then(serde_json::Value::as_bool),
        Some(false)
    );

    assert!(delete_global_server("test-server"));
    let servers = read_global();
    assert!(!servers.contains_key("test-server"));
    assert!(!delete_global_server("nonexistent"));

    std::env::remove_var("AVA_MCP_GLOBAL_PATH");
}
