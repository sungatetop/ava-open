//! Plugin directory scanning.
//!
//! Discovers plugin metadata from `plugin.json` (or `.codex-plugin/plugin.json`
//! overlay) and scans the plugin root for Ava components: `skills/`, root
//! `mcp.json`, `agents/`, `resources/`, plus Codex `.app.json` apps.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::model::{
    PluginAppComponent, PluginComponent, PluginComponents, PluginMcpComponent, PluginMetadata,
};

/// `plugin.json` (Agent Plugins 1.0.0 manifest).
pub const MANIFEST_FILE_NAME: &str = "plugin.json";
/// Codex/Agent Plugin overlay manifest 目录（覆盖根 `plugin.json` 的同名字段）。
pub const CODEX_OVERLAY_DIR: &str = ".codex-plugin";

/// Parsed root `mcp.json` (only the `mcpServers` map is used).
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MCPConfig {
    #[serde(default)]
    mcp_servers: std::collections::HashMap<String, MCPServerConfig>,
}

#[derive(serde::Deserialize)]
struct MCPServerConfig {
    #[serde(default)]
    transport: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
}

/// Reads and validates `plugin.json` from a plugin directory.
///
/// 兼容两种清单形态：
/// - 根 `plugin.json`（Ava / Agent Plugins）；
/// - Codex/Agent Plugin：`.codex-plugin/plugin.json` 作为 overlay，**覆盖**根
///   `plugin.json` 的同名字段（与 Codex 解析行为一致）。
pub fn load_metadata_from_dir(dir: &Path) -> Result<PluginMetadata, String> {
    if !dir.is_dir() {
        return Err(format!(
            "Plugin source is not a directory: {}",
            dir.display()
        ));
    }
    let root_manifest = dir.join(MANIFEST_FILE_NAME);
    let overlay_manifest = dir.join(CODEX_OVERLAY_DIR).join(MANIFEST_FILE_NAME);
    if !root_manifest.is_file() && !overlay_manifest.is_file() {
        return Err(format!(
            "Plugin source is missing {} (or {}/{}): {}",
            MANIFEST_FILE_NAME,
            CODEX_OVERLAY_DIR,
            MANIFEST_FILE_NAME,
            dir.display()
        ));
    }
    // 根 manifest 为基准；overlay 存在时做字段级合并（overlay 覆盖根）。
    let mut value = if root_manifest.is_file() {
        parse_json_file(&root_manifest, MANIFEST_FILE_NAME)?
    } else {
        serde_json::json!({})
    };
    if overlay_manifest.is_file() {
        let overlay = parse_json_file(
            &overlay_manifest,
            &format!("{CODEX_OVERLAY_DIR}/{MANIFEST_FILE_NAME}"),
        )?;
        merge_overlay(&mut value, overlay);
    }
    PluginMetadata::from_conformant(&value)
}

/// 逐字段合并 overlay 到 base（对象递归合并；标量/数组由 overlay 覆盖）。
fn merge_overlay(base: &mut Value, overlay: Value) {
    if let (Value::Object(base_map), Value::Object(overlay_map)) = (base, overlay) {
        for (k, v) in overlay_map {
            if let Some(base_entry) = base_map.get_mut(&k) {
                if v.is_object() {
                    if let Value::Object(_) = base_entry {
                        merge_overlay(base_entry, v);
                        continue;
                    }
                }
            }
            base_map.insert(k, v);
        }
    }
}

fn parse_json_file(path: &Path, label: &str) -> Result<Value, String> {
    let content = fs::read_to_string(path).map_err(|e| format!("Failed to read {label}: {e}"))?;
    serde_json::from_str(&content).map_err(|e| format!("Invalid {label}: {e}"))
}

/// Scans a plugin directory and returns every component it contains.
///
/// 组件定位优先使用 manifest 声明的路径（`skills` / `mcpServers` / `apps` / `hooks`，
/// Codex/Agent Plugin 形态），未声明时回退固定目录扫描（`skills/`、根 `mcp.json`、
/// `agents/`、`resources/`，Ava 形态）。
pub fn scan_components(plugin_dir: &Path) -> Result<PluginComponents, String> {
    let meta = load_metadata_from_dir(plugin_dir).ok();
    let plugin_name = plugin_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("plugin");
    // 技能：manifest 声明路径优先，否则回退固定 skills/ 目录。
    let skills = match meta.as_ref().and_then(|m| m.skills.as_ref()) {
        Some(decl) => scan_declared_skill_dirs(plugin_dir, decl),
        None => scan_skill_dirs(plugin_dir)?,
    };
    // MCP：manifest 声明的 mcpServers（文件路径）优先，否则回退根 mcp.json。
    let mcp_servers = match meta.as_ref().and_then(|m| m.mcp_servers.as_ref()) {
        Some(decl) if decl.is_string() => {
            let mcp_path = resolve_manifest_path(plugin_dir, decl.as_str().unwrap_or("mcp.json"));
            load_mcp_file(&mcp_path)?
                .into_iter()
                .map(|(name, config)| PluginMcpComponent {
                    runtime_server_name: plugin_mcp_runtime_name(plugin_name, &name),
                    name,
                    transport: config.transport,
                    command: config.command,
                    args: config.args.unwrap_or_default(),
                })
                .collect()
        }
        _ => load_plugin_mcp_servers(plugin_dir)?
            .into_iter()
            .map(|(name, config)| PluginMcpComponent {
                runtime_server_name: plugin_mcp_runtime_name(plugin_name, &name),
                name,
                transport: config.transport,
                command: config.command,
                args: config.args.unwrap_or_default(),
            })
            .collect(),
    };
    let agents = scan_file_list(plugin_dir, "agents", &["yml", "yaml"])?;
    let resources = scan_file_list(
        plugin_dir,
        "resources",
        &["md", "txt", "yml", "yaml", "json"],
    )?;
    // Apps：manifest 声明的 apps 路径（字符串）优先，否则回退根 `.app.json`。
    let apps = match meta.as_ref().and_then(|m| m.apps.as_ref()) {
        Some(decl) => {
            let app_path = resolve_manifest_path(plugin_dir, decl);
            load_apps_from_file(&app_path)
        }
        None => load_apps_from_file(&plugin_dir.join(".app.json")),
    };
    Ok(PluginComponents {
        skills,
        mcp_servers,
        agents,
        resources,
        apps,
    })
}

/// 解析 Codex/Agent Plugin app 配置文件（`.app.json` 或 manifest `apps` 指向的文件）。
///
/// 格式（与 Codex `.app.json` 约定一致）：
/// ```json
/// { "apps": { "<name>": { "id": "connector_<x>", "category": "sales" } } }
/// ```
/// 跳过 connector_id 为空的声明。
fn load_apps_from_file(app_path: &Path) -> Vec<PluginAppComponent> {
    let Ok(content) = fs::read_to_string(app_path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&content) else {
        return Vec::new();
    };
    let Some(apps) = value.get("apps").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, entry) in apps {
        let connector_id = entry
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if connector_id.is_empty() {
            continue;
        }
        let category = entry
            .get("category")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        out.push(PluginAppComponent {
            name: name.clone(),
            connector_id,
            category,
        });
    }
    out
}

/// 解析 manifest 声明的相对路径（`./` 前缀可选，防路径穿越），返回插件根下绝对路径。
fn resolve_manifest_path(plugin_dir: &Path, declared: &str) -> PathBuf {
    let trimmed = declared.trim();
    let rel = trimmed.strip_prefix("./").unwrap_or(trimmed);
    plugin_dir.join(rel)
}

/// 扫描 manifest 声明的技能路径（字符串或数组），每个子目录含 `SKILL.md` 即一个技能。
fn scan_declared_skill_dirs(plugin_dir: &Path, decl: &Value) -> Vec<PluginComponent> {
    let paths: Vec<String> = match decl {
        Value::String(s) => vec![s.clone()],
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| v.as_str().map(std::string::ToString::to_string))
            .collect(),
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for p in paths {
        let base = resolve_manifest_path(plugin_dir, &p);
        let entries = match fs::read_dir(&base) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let skill_md = entry.path().join("SKILL.md");
            if !entry.path().is_dir() || !skill_md.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let (title, description) = parse_skill_frontmatter(&skill_md);
            out.push(PluginComponent {
                name: name.clone(),
                path: format!("{p}/{name}"),
                title,
                description,
            });
        }
    }
    out
}

/// Scans the fixed `skills/` directory. Each immediate child containing
/// `SKILL.md` is one skill; parses its frontmatter for name/description.
fn scan_skill_dirs(plugin_dir: &Path) -> Result<Vec<PluginComponent>, String> {
    let skills_dir = plugin_dir.join("skills");
    if !skills_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut skills = Vec::new();
    let entries = fs::read_dir(&skills_dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        let skill_md = path.join("SKILL.md");
        if !path.is_dir() || !skill_md.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("skill")
            .to_string();
        let (title, description) = parse_skill_frontmatter(&skill_md);
        skills.push(PluginComponent {
            name: name.clone(),
            path: format!("skills/{name}"),
            title,
            description,
        });
    }
    Ok(skills)
}

/// Scans a fixed component directory and returns `PluginComponent` entries.
fn scan_file_list(
    plugin_dir: &Path,
    dir_name: &str,
    exts: &[&str],
) -> Result<Vec<PluginComponent>, String> {
    let comp_dir = plugin_dir.join(dir_name);
    if !comp_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    let entries = fs::read_dir(&comp_dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_match = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|ext| exts.contains(&ext))
            .unwrap_or(false);
        if is_match {
            if let Some(name) = path.file_stem().and_then(|n| n.to_str()) {
                results.push(PluginComponent {
                    name: name.to_string(),
                    path: format!(
                        "{dir_name}/{}",
                        path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                    ),
                    title: None,
                    description: None,
                });
            }
        }
    }
    Ok(results)
}

/// Loads MCP servers from a `mcp.json` file (root or manifest-declared path).
fn load_mcp_file(mcp_path: &Path) -> Result<Vec<(String, MCPServerConfig)>, String> {
    if !mcp_path.is_file() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(mcp_path)
        .map_err(|e| format!("Failed to read MCP config {}: {e}", mcp_path.display()))?;
    let config: MCPConfig = serde_json::from_str(&content)
        .map_err(|e| format!("Invalid MCP config {}: {e}", mcp_path.display()))?;
    Ok(config.mcp_servers.into_iter().collect())
}

/// Loads MCP servers from the root `mcp.json` (Agent Plugins fixed location).
fn load_plugin_mcp_servers(plugin_dir: &Path) -> Result<Vec<(String, MCPServerConfig)>, String> {
    load_mcp_file(&plugin_dir.join("mcp.json"))
}

/// Derives the runtime MCP server name: `plugin_{plugin_name}_{server_name}`.
pub fn plugin_mcp_runtime_name(plugin_name: &str, server_name: &str) -> String {
    let sanitized: String = plugin_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("plugin_{sanitized}_{server_name}")
}

/// Resolves the plugin documentation path (README.md or PLUGIN.md).
pub fn resolve_plugin_document_path(plugin_dir: &Path) -> Result<PathBuf, String> {
    for name in ["README.md", "PLUGIN.md"] {
        let candidate = plugin_dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Plugin documentation not found in {} (expected README.md or PLUGIN.md)",
        plugin_dir.display()
    ))
}

/// Lightweight YAML frontmatter parser (only `name` / `description` fields).
fn parse_skill_frontmatter(skill_md: &Path) -> (Option<String>, Option<String>) {
    let content = match fs::read_to_string(skill_md) {
        Ok(c) => c,
        Err(_) => return (None, None),
    };
    if !content.trim_start().starts_with("---") {
        return (None, None);
    }
    let body = content.trim_start();
    let end_idx = match body[3..].find("---") {
        Some(i) => i,
        None => return (None, None),
    };
    let yaml_str = &body[3..3 + end_idx];
    let mut title = None;
    let mut description = None;
    for line in yaml_str.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("name:") {
            title = Some(trim_yaml_value(v));
        } else if let Some(v) = line.strip_prefix("description:") {
            description = Some(trim_yaml_value(v));
        }
    }
    (title, description)
}

fn trim_yaml_value(v: &str) -> String {
    v.trim().trim_matches('"').trim_matches('\'').to_string()
}

/// Recursively copies a directory tree.
pub fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
