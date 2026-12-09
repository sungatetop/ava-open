//! 插件管理工具面 — Agent 自主安装插件。
//!
//! 插件安装工具面（与 Codex 的对应 handler 等价）：
//! - [`ListAvailablePluginsTool`]：列出广场可装插件（内置副本目录）及安装/启用状态；
//! - [`InstallPluginTool`]：安装广场插件到指定 scope 并启用（**需用户审批**，
//!   `requires_approval = true`，用户确认后安装），
//!   安装后同步插件技能目录（skills 进入技能系统，受启停门控）。
//!
//! 用户安装/启停仍以 HTTP 端点为准（前端插件广场）；这两个工具是 Agent 在对话中
//! 自主完成「发现 → 请求安装」闭环的通道。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use super::manager::PluginManager;
use crate::skills::SkillsManager;

/// 执行结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// `ListAvailablePlugins` — 列出广场可装插件清单。
pub struct ListAvailablePluginsTool {
    plugins: Arc<PluginManager>,
}

impl ListAvailablePluginsTool {
    pub fn new(plugins: Arc<PluginManager>) -> Self {
        Self { plugins }
    }
}

impl AgentTool for ListAvailablePluginsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListAvailablePlugins".into(),
            description: Some(
                "List plugins available for installation from the plugin square.\n\n\
                 Returns each plugin's name, display name, description, version, component \
                 summary (skills / MCP servers / agents), and its current installed & enabled \
                 state. Use `InstallPlugin` to install one after confirming with the user."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "plugins".into(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let plugins = Arc::clone(&self.plugins);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_list_plugins(&plugins).map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// `ListAvailablePlugins` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
fn run_list_plugins(plugins: &PluginManager) -> Result<Value, String> {
    let mut out = Vec::new();
    for info in plugins.list_builtin() {
        // 已安装以 DB 状态行为准（广场源与安装目录同目录，文件存在 ≠ 已安装）；
        // 未安装项的 enabled 无意义（false）。
        let is_installed = plugins.is_installed(&info.id);
        let enabled = if is_installed { info.enabled } else { false };
        out.push(json!({
            "id": info.id,
            "name": info.name,
            "displayName": info.display_name,
            "description": info.description,
            "version": info.version,
            "scope": info.scope,
            "installed": is_installed,
            "enabled": enabled,
            "skills": info.components.skills.len(),
            "mcpServers": info.components.mcp_servers.len(),
            "agents": info.components.agents.len(),
        }));
    }
    out.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });
    Ok(json!({ "plugins": out }))
}

/// `InstallPlugin` — 安装广场插件到指定 scope 并启用（需用户审批）。
pub struct InstallPluginTool {
    plugins: Arc<PluginManager>,
    skills: Arc<SkillsManager>,
}

impl InstallPluginTool {
    pub fn new(plugins: Arc<PluginManager>, skills: Arc<SkillsManager>) -> Self {
        Self { plugins, skills }
    }
}

impl AgentTool for InstallPluginTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "InstallPlugin".into(),
            description: Some(
                "Install a plugin from the plugin square and enable it.\n\n\
                 Requires explicit user confirmation (approval). `name` is the plugin name \
                 from `ListAvailablePlugins`; `scope` defaults to \"global\" (available in \
                 all workspaces; use \"project\" for the current workspace only). After \
                 installation the plugin is enabled: its skills join the skill catalog and \
                 its MCP servers join the tool registry. Users can disable or uninstall it \
                 later in the plugins settings."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "The plugin name from ListAvailablePlugins." },
                    "scope": {
                        "type": "string",
                        "enum": ["global", "project"],
                        "description": "Installation scope. Defaults to \"global\"."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "medium".into(),
            requires_approval: true,
            category: "plugins".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let plugins = Arc::clone(&self.plugins);
        let skills = Arc::clone(&self.skills);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_install_plugin(&plugins, &skills, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// `InstallPlugin` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_install_plugin(
    plugins: &PluginManager,
    skills: &SkillsManager,
    arguments: &Value,
) -> Result<Value, String> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("InstallPlugin: missing 'name'")?;
    let scope = arguments
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("global");

    // 安装（原子复制 + manifest 校验）。
    let info = match plugins.install_builtin(name, scope) {
        Ok(info) => info,
        Err(e) => return Ok(json!({ "error": e })),
    };
    // 安装即启用（用户批准后进入可用状态）。
    if let Err(e) = plugins.set_enabled(&info.id, true) {
        return Ok(json!({ "error": e, "installed": true, "id": info.id }));
    }
    // 同步插件技能目录：技能进入技能目录分节与 Skill 工具。
    skills.set_plugin_dirs(plugins.enabled_plugin_skill_dirs());
    tracing::info!(plugin = %info.id, scope, "plugin installed and enabled via InstallPlugin tool");

    Ok(json!({
        "success": true,
        "id": info.id,
        "name": info.name,
        "version": info.version,
        "scope": info.scope,
        "enabled": true,
        "skills": info.components.skills.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
        "mcpServers": info.components.mcp_servers.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
        "note": "Plugin installed and enabled. Restart-free: tools are picked up on the next turn."
    }))
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
