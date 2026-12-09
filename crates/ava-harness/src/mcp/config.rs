//! MCP 服务器配置 — 标准 `mcpServers` JSON，两级存储：全局 + 工作区。
//!
//! 全局：     `~/.ava-ai/mcp.json`
//! 工作区：   `<workspace>/.ava/mcp.json`  （覆盖全局，但仅工作区受信任后加载）
//!
//! 兼容 Claude Desktop / Cursor / Codex 的 `mcpServers` 格式。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::transcript::data_dir;

/// 工作区 MCP 配置的相对路径（相对于工作区根）。
const WORKSPACE_MCP_RELPATH: &str = ".ava/mcp.json";

/// 传输类型自动检测的 HTTP 标记。
const HTTP_TYPES: &[&str] = &["http", "https", "sse", "streamable-http", "streamable_http"];

/// MCP 服务器定义。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MCPServerDef {
    pub name: String,
    #[serde(default)]
    pub transport: String, // "stdio" | "http"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_tools: Option<Vec<String>>,
}

fn default_enabled() -> bool {
    true
}

impl MCPServerDef {
    /// 从原始的 `mcpServers` 条目解析。
    pub fn parse(name: &str, raw: &serde_json::Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let declared = obj
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::to_lowercase)
            .unwrap_or_default();
        let has_url = obj.get("url").and_then(|v| v.as_str()).is_some();
        let is_http = HTTP_TYPES.contains(&declared.as_str()) || has_url;
        let transport = if is_http { "http".to_string() } else { "stdio".to_string() };

        Some(MCPServerDef {
            name: name.to_string(),
            transport,
            command: obj.get("command").and_then(|v| v.as_str()).map(String::from),
            args: obj
                .get("args")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            env: obj
                .get("env")
                .and_then(|v| v.as_object())
                .map(|e| {
                    e.iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                        .collect()
                })
                .unwrap_or_default(),
            cwd: obj.get("cwd").and_then(|v| v.as_str()).map(String::from),
            url: obj.get("url").and_then(|v| v.as_str()).map(String::from),
            headers: obj
                .get("headers")
                .and_then(|v| v.as_object())
                .map(|h| {
                    h.iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                        .collect()
                })
                .unwrap_or_default(),
            enabled: obj
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            include_tools: obj
                .get("include_tools")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()),
            exclude_tools: obj
                .get("exclude_tools")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()),
        })
    }
}

// -- 全局配置文件路径 -----------------------------------------------------------

/// 全局 MCP 配置文件路径：`<data_dir>/mcp.json`。
///
/// 测试时可通过 `AVA_MCP_GLOBAL_PATH` 环境变量覆盖。
pub fn global_mcp_path() -> PathBuf {
    if let Ok(overridden) = std::env::var("AVA_MCP_GLOBAL_PATH") {
        return PathBuf::from(overridden);
    }
    data_dir().join("mcp.json")
}

// -- 读取 ----------------------------------------------------------------------

/// 读取一个 JSON 文件，返回 `mcpServers` 的原始 map。
fn read_raw(path: &Path) -> HashMap<String, serde_json::Value> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return HashMap::new(),
    };
    let parsed: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => return HashMap::new(),
    };
    parsed
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default()
}

// -- 配置路径 -------------------------------------------------------------------

/// 配置文件的加载路径列表（按优先级：全局优先）。
fn config_paths(
    workspace: Option<&Path>,
    workspace_trusted: bool,
) -> Vec<PathBuf> {
    let mut paths = vec![global_mcp_path()];
    if let Some(ws) = workspace {
        if workspace_trusted {
            paths.push(ws.join(WORKSPACE_MCP_RELPATH));
        }
    }
    paths
}

// -- 加载 ----------------------------------------------------------------------

/// 合并全局 +（受信任时）工作区 MCP 配置，返回解析后的服务器定义列表。
///
/// 全局配置在名称冲突时胜出（防止工作区重定义全局服务器）。
pub fn load_mcp_servers(
    workspace: Option<&Path>,
    workspace_trusted: bool,
) -> Vec<MCPServerDef> {
    let mut merged: HashMap<String, serde_json::Value> = HashMap::new();
    for path in config_paths(workspace, workspace_trusted) {
        for (name, raw) in read_raw(&path) {
            merged.entry(name).or_insert(raw); // 全局优先 → 全局胜出
        }
    }
    merged
        .into_iter()
        .filter_map(|(name, raw)| MCPServerDef::parse(&name, &raw))
        .filter(|s| s.enabled)
        .collect()
}

// -- 全局 CRUD 操作 ------------------------------------------------------------

/// 读取全局 MCP 配置原始 map。
pub fn read_global() -> HashMap<String, serde_json::Value> {
    read_raw(&global_mcp_path())
}

fn write_global(servers: &HashMap<String, serde_json::Value>) {
    let path = global_mcp_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = serde_json::json!({ "mcpServers": servers });
    let tmp = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(&content) {
        let _ = std::fs::write(&tmp, &json);
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 新增或覆盖一个全局服务器。
pub fn put_global_server(name: &str, config: serde_json::Value) {
    let mut servers = read_global();
    servers.insert(name.to_string(), config);
    write_global(&servers);
}

/// 合并更新一个全局服务器。返回 true 表示存在并更新。
pub fn patch_global_server(name: &str, changes: serde_json::Value) -> bool {
    let mut servers = read_global();
    let entry = match servers.get_mut(name) {
        Some(e) => e,
        None => return false,
    };
    if let (Some(existing), Some(patch)) = (entry.as_object_mut(), changes.as_object()) {
        for (k, v) in patch {
            existing.insert(k.clone(), v.clone());
        }
    }
    write_global(&servers);
    true
}

/// 删除一个全局服务器。返回 true 表示存在并删除。
pub fn delete_global_server(name: &str) -> bool {
    let mut servers = read_global();
    if servers.remove(name).is_some() {
        write_global(&servers);
        true
    } else {
        false
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
