//! Plugin data model (Agent Plugins 1.0.0 aligned).
//!
//! A plugin is described by a small [`PluginMetadata`] (parsed from a conformant
//! `plugin.json` plus Ava extension fields) and its runtime components are
//! discovered by scanning the plugin directory — whatever the plugin contains
//! is what gets exposed.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Standard `plugin.json` metadata fields plus Ava / Codex extension fields.
///
/// Compatible with both manifest shapes:
/// - **Ava / Agent Plugins**: top-level `id`, `displayName` (Ava extension), components discovered by fixed directory scanning;
/// - **Codex / Agent Plugin**: `.codex-plugin/plugin.json` (may overlay root `plugin.json`), component paths declared explicitly
///   in `skills` / `mcpServers`, display fields in `interface`.
///
/// Top-level `id` falls back to `name@local` (Codex `PluginId = <name>@<marketplace>` compatible).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginMetadata {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub author: Option<PluginAuthor>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Codex/Agent Plugin component path declarations (`./`-relative).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Value>,
    /// Codex/Agent Plugin display info (displayName / logo / defaultPrompt etc).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<PluginInterface>,
}

/// Codex/Agent Plugin `interface` block (display fields, not runtime components).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginInterface {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_dark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_prompt: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginAuthor {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// A single discovered component of a plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginComponent {
    /// Component name (skill directory name, file stem, or server key).
    pub name: String,
    /// Relative path from the plugin root.
    pub path: String,
    /// Optional human-readable title (e.g. parsed from SKILL.md frontmatter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional description (e.g. parsed from SKILL.md frontmatter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// An MCP server discovered from the root `mcp.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginMcpComponent {
    /// Logical server name from `mcp.json` `mcpServers` keys.
    pub name: String,
    /// Runtime server name derived as `plugin_{plugin_name}_{server_name}`.
    pub runtime_server_name: String,
    /// Transport (stdio / sse / http / streamable_http / remote).
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// 用户对插件 MCP server 的安全策略门控（与 Codex `PluginMcpServerConfig` 兼容）。
///
/// 只允许**收紧**插件声明的限制，绝不放宽：
/// - `enabled = false` 时跳过该 server（不装配）；
/// - `enabled_tools` / `disabled_tools` 过滤暴露的工具（先 include 后 exclude）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginMcpPolicy {
    /// 用户是否允许启用此 server（false 则完全禁用）。
    #[serde(default = "default_policy_enabled")]
    pub enabled: bool,
    /// 工具白名单（仅暴露列出的工具）；`None` 表示不限制。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_tools: Option<Vec<String>>,
    /// 工具黑名单（始终移除列出的工具）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_tools: Option<Vec<String>>,
}

fn default_policy_enabled() -> bool {
    true
}

impl PluginMcpPolicy {
    /// 将策略应用到 `MCPServerDef`（只收紧，不拓宽）。
    ///
    /// 返回 `false` 表示该 server 被策略禁用，不应装配。
    pub fn apply_to(&self, def: &mut ava_harness::mcp::MCPServerDef) -> bool {
        if !self.enabled {
            return false;
        }
        // include 优先：策略声明的白名单与服务器已有白名单取交集（收紧）。
        if let Some(enabled) = &self.enabled_tools {
            def.include_tools = Some(match &def.include_tools {
                Some(declared) => declared
                    .iter()
                    .filter(|t| enabled.contains(t))
                    .cloned()
                    .collect(),
                None => enabled.clone(),
            });
        }
        // exclude 合并：策略黑名单并入服务器已有黑名单（收紧）。
        if let Some(disabled) = &self.disabled_tools {
            let list = def.exclude_tools.get_or_insert_with(Vec::new);
            for t in disabled {
                if !list.contains(t) {
                    list.push(t.clone());
                }
            }
        }
        true
    }
}

/// A single Codex/Agent Plugin app declaration (from `.app.json` or manifest `apps`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginAppComponent {
    /// App display name (`.app.json` `apps` key).
    pub name: String,
    /// Connector id (`.app.json` entry `id`, e.g. `connector_hubspot`).
    pub connector_id: String,
    /// Optional category (e.g. `sales`, `productivity`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// All components discovered by scanning the plugin directory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginComponents {
    #[serde(default)]
    pub skills: Vec<PluginComponent>,
    #[serde(default)]
    pub mcp_servers: Vec<PluginMcpComponent>,
    #[serde(default)]
    pub agents: Vec<PluginComponent>,
    #[serde(default)]
    pub resources: Vec<PluginComponent>,
    /// Codex/Agent Plugin app declarations (`.app.json`).
    #[serde(default)]
    pub apps: Vec<PluginAppComponent>,
}

impl PluginComponents {
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
            && self.mcp_servers.is_empty()
            && self.agents.is_empty()
            && self.resources.is_empty()
            && self.apps.is_empty()
    }
}

/// Runtime state of one plugin MCP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginMcpRuntimeInfo {
    pub name: String,
    pub runtime_server_name: String,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub tools_count: usize,
}

/// Runtime state of a plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRuntimeInfo {
    /// "enabled" | "disabled" | "error"
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub mcp_servers: Vec<PluginMcpRuntimeInfo>,
}

/// External DTO exposed to the frontend (metadata + install state + components + runtime).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PluginAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub enabled: bool,
    /// "global" | "workspace"
    pub scope: String,
    pub components: PluginComponents,
    pub runtime: PluginRuntimeInfo,
}

impl PluginMetadata {
    /// Parses a conformant `plugin.json` (standard fields + Ava / Codex extension
    /// fields) into [`PluginMetadata`].
    ///
    /// - `id` 为 Ava 扩展字段；缺省时回退为 `name@local`（与 Codex `PluginId` 兼容）。
    /// - `display_name` 缺省时从 `interface.displayName` 回退（Codex/Agent Plugin 形态）。
    pub fn from_conformant(value: &Value) -> Result<Self, String> {
        let mut meta: PluginMetadata = serde_json::from_value(value.clone())
            .map_err(|e| format!("Invalid plugin.json: {e}"))?;
        // Ava 顶层 id 缺省 → 回退 name@local（Codex PluginId 形态）。
        if meta.id.trim().is_empty() {
            if meta.name.trim().is_empty() {
                return Err("plugin.json is missing required field 'name'".to_string());
            }
            meta.id = format!("{}@local", meta.name);
        }
        if meta.name.trim().is_empty() {
            return Err("plugin.json is missing required field 'name'".to_string());
        }
        if meta.version.trim().is_empty() {
            return Err("plugin.json is missing required field 'version'".to_string());
        }
        // displayName 回退 interface.displayName（Codex/Agent Plugin 形态）。
        if meta.display_name.is_none() {
            meta.display_name = meta.interface.as_ref().and_then(|i| i.display_name.clone());
        }
        Ok(meta)
    }
}

/// 类型化插件错误（判别联合）。
///
/// 取代字符串错误匹配，为前端提供结构化错误展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    /// 插件路径不存在。
    PathNotFound,
    /// `plugin.json` 解析失败。
    ManifestParseError { message: String },
    /// 插件 ID 非法（字符集/路径遍历）。
    InvalidId { id: String },
    /// 插件内 MCP 配置无效。
    McpConfigInvalid { message: String },
    /// 依赖未满足。
    DependencyUnsatisfied { message: String },
    /// 市场/来源被阻止。
    MarketplaceBlocked { message: String },
}

impl PluginError {
    /// 供前端展示的错误码（snake_case）。
    pub fn code(&self) -> &'static str {
        match self {
            PluginError::PathNotFound => "path_not_found",
            PluginError::ManifestParseError { .. } => "manifest_parse_error",
            PluginError::InvalidId { .. } => "invalid_id",
            PluginError::McpConfigInvalid { .. } => "mcp_config_invalid",
            PluginError::DependencyUnsatisfied { .. } => "dependency_unsatisfied",
            PluginError::MarketplaceBlocked { .. } => "marketplace_blocked",
        }
    }
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PluginError::PathNotFound => write!(f, "plugin path not found"),
            PluginError::ManifestParseError { message } => {
                write!(f, "invalid plugin manifest: {message}")
            }
            PluginError::InvalidId { id } => {
                write!(f, "invalid plugin id: {id}")
            }
            PluginError::McpConfigInvalid { message } => {
                write!(f, "invalid plugin MCP config: {message}")
            }
            PluginError::DependencyUnsatisfied { message } => {
                write!(f, "unsatisfied plugin dependency: {message}")
            }
            PluginError::MarketplaceBlocked { message } => {
                write!(f, "plugin marketplace blocked: {message}")
            }
        }
    }
}

impl std::error::Error for PluginError {}

/// 校验插件 ID（与 Codex 规则一致）。
///
/// 严格字符集约束（小写字母、数字、`-`、`_`、`.`），禁止 `..`/`/`/`\` 等路径遍历
/// 与空白，防止插件 ID 被用作路径段时逃逸 scope 目录。
pub fn validate_plugin_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("Plugin id is required.".into());
    }
    if id.len() > 128 {
        return Err("Plugin id too long (limit 128 characters).".into());
    }
    if id.contains("..")
        || id.contains('/')
        || id.contains('\\')
        || id.contains(char::is_whitespace)
    {
        return Err("Plugin id may only contain lowercase letters, digits, '-', '_', and '.', and must not contain path separators.".into());
    }
    let valid = id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'));
    if !valid || id.starts_with('.') || id.ends_with('.') {
        return Err("Plugin id may only contain lowercase letters, digits, '-', '_', and '.', and must not start or end with a dot.".into());
    }
    Ok(())
}

/// 校验插件版本段（与 Codex 规则一致）。
///
/// 版本段会被用作缓存目录路径段（`plugins/cache/<plugin>/<version>/`），故必须
/// 限制字符集并禁止路径穿越。允许 `[A-Za-z0-9._+-]`，禁止 `..`/空白/路径分隔符，
/// 且不得以 `.` 开头。
pub fn validate_plugin_version(version: &str) -> Result<(), String> {
    if version.is_empty() {
        return Err("Plugin version is required.".into());
    }
    if version.len() > 64 {
        return Err("Plugin version too long (limit 64 characters).".into());
    }
    if version.contains("..")
        || version.contains('/')
        || version.contains('\\')
        || version.contains(char::is_whitespace)
    {
        return Err(
            "Plugin version may only contain [A-Za-z0-9._+-] and must not contain path separators."
                .into(),
        );
    }
    let valid = version
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    if !valid || version.starts_with('.') || version.ends_with('.') {
        return Err(
            "Plugin version may only contain [A-Za-z0-9._+-] and must not start or end with a dot."
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
