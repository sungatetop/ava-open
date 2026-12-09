//! MCP 管理工具面 — Agent 自主管理全局 MCP servers。
//!
//! 对齐 `plugins::tools` 的插件工具面形态（发现 → 审批 → 变更）：
//! - [`ListMcpServersTool`]：列出已配置的全局 MCP servers 及启停状态（低风险，免审批）；
//! - [`SetMcpServerEnabledTool`]：启用 / 禁用指定 server（**需用户审批**——启停直接
//!   改变 Agent 的可用工具面）；
//! - [`AddMcpServerTool`]：添加 MCP server（**需用户审批**——stdio 意味着执行任意
//!   本地命令，http 意味着对外发起连接）。
//!
//! 生效语义：MCP 工具在会话新建/恢复时按 enabled 配置装配（见 `sessions.rs` 的
//! `prepare_mcp_tools`），配置变更在下次会话生效；禁用会即时关闭连接池，使既有
//! MCP 工具调用立刻失败。删除 server 与连接测试 UI 仍以 HTTP 端点为准（前端管理）。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use crate::mcp::McpManager;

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

/// `ListMcpServers` — 列出全局配置的 MCP servers。
pub struct ListMcpServersTool {
    mcp: Arc<McpManager>,
}

impl ListMcpServersTool {
    pub fn new(mcp: Arc<McpManager>) -> Self {
        Self { mcp }
    }
}

impl AgentTool for ListMcpServersTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListMcpServers".into(),
            description: Some(
                "List globally configured MCP servers with their transport (stdio/http), \
                 connection info (command/args or url), enabled state, and tool filters \
                 (include_tools / exclude_tools).\n\n\
                 Use `SetMcpServerEnabled` to toggle one, or `AddMcpServer` to add a new one."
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
            category: "mcp".into(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let mcp = Arc::clone(&self.mcp);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_list_servers(&mcp);
            Ok(native_result(value))
        })
    }
}

/// `ListMcpServers` 执行体（同步查询，结果恒为 Ok）。
fn run_list_servers(mcp: &McpManager) -> Value {
    let servers = mcp.list();
    json!({
        "servers": servers,
        "note": "The MCP toolset is assembled when a session is created or resumed; \
                 configuration changes take effect for new/resumed sessions."
    })
}

/// `SetMcpServerEnabled` — 启用 / 禁用指定 MCP server（需用户审批）。
pub struct SetMcpServerEnabledTool {
    mcp: Arc<McpManager>,
}

impl SetMcpServerEnabledTool {
    pub fn new(mcp: Arc<McpManager>) -> Self {
        Self { mcp }
    }
}

impl AgentTool for SetMcpServerEnabledTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SetMcpServerEnabled".into(),
            description: Some(
                "Enable or disable a configured MCP server by name.\n\n\
                 Requires explicit user confirmation (approval). Disabling closes its live \
                 connections immediately and removes its tools from newly built sessions; \
                 enabling makes its tools join the registry for new/resumed sessions. Use \
                 `ListMcpServers` to discover names."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "The server name from ListMcpServers." },
                    "enabled": { "type": "boolean", "description": "true to enable, false to disable." }
                },
                "required": ["name", "enabled"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "medium".into(),
            requires_approval: true,
            category: "mcp".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let mcp = Arc::clone(&self.mcp);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_set_enabled(&mcp, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// `SetMcpServerEnabled` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_set_enabled(mcp: &McpManager, arguments: &Value) -> Result<Value, String> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("SetMcpServerEnabled: missing 'name'")?;
    let enabled = arguments
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or("SetMcpServerEnabled: missing boolean 'enabled'")?;

    let patched = match mcp.patch(name, json!({ "enabled": enabled })) {
        Ok(patched) => patched,
        Err(e) => return Ok(json!({ "error": e })),
    };
    if !patched {
        return Ok(json!({ "error": format!("unknown MCP server: {name}") }));
    }
    // 禁用即时断连：旧会话仍持有的该 server 工具调用立刻失败（连接池按需重连）。
    if !enabled {
        mcp.disconnect().await;
    }
    tracing::info!(server = %name, enabled, "MCP server toggled via SetMcpServerEnabled tool");
    Ok(json!({
        "success": true,
        "name": name,
        "enabled": enabled,
        "note": if enabled {
            "Enabled. Its tools join the registry for new/resumed sessions."
        } else {
            "Disabled. Connections closed; existing tool calls fail immediately and \
             its tools leave newly built sessions."
        }
    }))
}

/// `AddMcpServer` — 添加全局 MCP server（需用户审批）。
pub struct AddMcpServerTool {
    mcp: Arc<McpManager>,
}

impl AddMcpServerTool {
    pub fn new(mcp: Arc<McpManager>) -> Self {
        Self { mcp }
    }
}

impl AgentTool for AddMcpServerTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "AddMcpServer".into(),
            description: Some(
                "Add a globally configured MCP server.\n\n\
                 Requires explicit user confirmation (approval): stdio servers execute a \
                 local command, http servers connect to a remote endpoint. Provide either \
                 `command` (+ optional `args` / `env` / `cwd`) for stdio, or `url` (+ \
                 optional `headers`) for http — the transport is inferred from the fields. \
                 The server is added enabled by default; a connection test runs on add and \
                 its result is returned as informational `connection`. Its tools join the \
                 registry for new/resumed sessions."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Unique server name." },
                    "command": { "type": "string", "description": "stdio: executable to launch." },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "stdio: command arguments."
                    },
                    "env": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "stdio: extra environment variables."
                    },
                    "cwd": { "type": "string", "description": "stdio: working directory." },
                    "url": { "type": "string", "description": "http: server endpoint URL." },
                    "headers": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "http: request headers (e.g. Authorization)."
                    },
                    "overwrite": {
                        "type": "boolean",
                        "description": "Replace an existing server with the same name. Defaults to false."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "mcp".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let mcp = Arc::clone(&self.mcp);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_add_server(&mcp, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// `AddMcpServer` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_add_server(mcp: &McpManager, arguments: &Value) -> Result<Value, String> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("AddMcpServer: missing 'name'")?;

    // 同名拒绝：覆盖必须显式 overwrite=true（需用户确认，避免静默改写现有 server 配置）。
    let exists = mcp.list().iter().any(|s| s["name"] == json!(name));
    let overwrite = arguments
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if exists && !overwrite {
        return Ok(json!({
            "error": format!("MCP server '{name}' already exists; pass overwrite=true to replace it."),
            "exists": true
        }));
    }

    // 组装 mcp.json 条目（字段透传给 MCPServerDef::parse，transport 由字段推断）。
    let mut config = Map::new();
    for key in ["command", "cwd", "url"] {
        if let Some(v) = arguments
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            config.insert(key.into(), json!(v));
        }
    }
    if let Some(v) = arguments.get("args").filter(|v| v.is_array()) {
        config.insert("args".into(), v.clone());
    }
    for key in ["env", "headers"] {
        if let Some(v) = arguments.get(key).filter(|v| v.is_object()) {
            config.insert(key.into(), v.clone());
        }
    }
    if let Err(e) = mcp.put(name, Value::Object(config)) {
        return Ok(json!({ "error": e }));
    }

    // 连接测试（信息性：server 可稍后重试，不因当前不可达而回滚添加）。
    let connection = mcp.test(name).await;
    tracing::info!(server = %name, overwrite, "MCP server added via AddMcpServer tool");
    Ok(json!({
        "success": true,
        "name": name,
        "replaced": exists,
        "connection": connection,
        "note": "Added and enabled. Its tools join the registry for new/resumed sessions."
    }))
}

#[cfg(test)]
#[path = "mcp_tools_tests.rs"]
mod tests;
