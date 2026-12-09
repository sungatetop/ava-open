//! MCP 工具包装 — 将 MCP 工具包装为原生 `crate::tool::AgentTool`（T5 原生化）。
//!
//! 行为约定：
//! - 工具名 `mcp__<server>__<tool>`，使用 `_` 替换非法字符，长度不超过 64
//! - 元数据 `category = "mcp"`，`risk_level` 固定 `medium`；审批由会话权限模式
//!   （manual/auto/full）统一裁决，MCP server 级不单独配置审批开关
//! - 工具过滤（`include_tools` / `exclude_tools`）
//! - 取消：执行期间监听取消令牌，取消即返回 `{"cancelled": true}`（无部分结果）

use std::sync::Arc;

use futures_util::future::BoxFuture;
use rmcp::model::Tool as McpTool;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use crate::tools::ToolMetadata;

use crate::mcp::config::MCPServerDef;
use crate::mcp::manager::MCPManager;

/// 工具名最大长度（OpenAI function-name 限制）。
const MAX_NAME: usize = 64;

/// 将 serde_json::Value 转换为 Arc<JsonObject>（用于 rmcp Tool 构造）。
#[allow(dead_code)]
fn value_to_arc_json_schema(value: serde_json::Value) -> Arc<serde_json::Map<String, serde_json::Value>> {
    match value {
        serde_json::Value::Object(map) => Arc::new(map),
        _ => Arc::new(serde_json::Map::new()),
    }
}

pub fn tool_name(server: &str, tool: &str) -> String {
    let sanitized = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect()
    };
    let base = format!("mcp__{}__{}", sanitized(server), sanitized(tool));
    if base.len() > MAX_NAME {
        base[..MAX_NAME].to_string()
    } else {
        base
    }
}

/// 过滤 MCP 工具列表（根据服务器配置）。
fn filter_tools(
    mcp_tools: &[McpTool],
    server: &MCPServerDef,
) -> Vec<McpTool> {
    let mut out = mcp_tools.to_vec();
    if let Some(include) = &server.include_tools {
        let allow: std::collections::HashSet<&str> =
            include.iter().map(std::string::String::as_str).collect();
        out.retain(|t| allow.contains(t.name.as_ref()));
    }
    if let Some(exclude) = &server.exclude_tools {
        let block: std::collections::HashSet<&str> =
            exclude.iter().map(std::string::String::as_str).collect();
        out.retain(|t| !block.contains(t.name.as_ref()));
    }
    out
}

/// 单个 MCP 工具包装（原生 [`AgentTool`]）。
pub struct MCPTool {
    /// 在 ava 注册表中的工具名（`mcp__<server>__<tool>`）。
    name: String,
    /// MCP 工具原始定义。
    mcp_tool: McpTool,
    /// 所属服务器引用（用于调用）。
    server: MCPServerDef,
    /// MCPManager 引用（用于执行）。
    manager: Arc<MCPManager>,
}

impl MCPTool {
    pub fn new(
        name: String,
        mcp_tool: McpTool,
        server: MCPServerDef,
        manager: Arc<MCPManager>,
    ) -> Self {
        Self {
            name,
            mcp_tool,
            server,
            manager,
        }
    }
}

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text: value.to_string() }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

impl AgentTool for MCPTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.clone(),
            description: Some(
                self.mcp_tool
                    .description
                    .clone()
                    .unwrap_or_default()
                    .chars()
                    .take(1024)
                    .collect(),
            ),
            input_schema: serde_json::to_value(&self.mcp_tool.input_schema)
                .unwrap_or(serde_json::json!({
                    "type": "object",
                    "properties": {}
                })),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "medium".to_string(),
            // MCP 工具不单独配置审批：是否审批由会话权限模式（manual/auto/full）
            // 与 allow/deny 规则统一裁决（SessionPermissionEngine）。
            requires_approval: false,
            category: "mcp".to_string(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let server = self.server.clone();
        let server_name = self.server.name.clone();
        let mcp_name = self.mcp_tool.name.clone();
        let arguments = call.arguments.clone();
        let manager = Arc::clone(&self.manager);
        let cancel = cancel.clone();
        Box::pin(async move {
            let result = tokio::select! {
                _ = cancel.cancelled() => {
                    return Ok(native_result(serde_json::json!({
                        "cancelled": true,
                        "server": server_name,
                        "tool": mcp_name,
                    })));
                }
                r = manager.call(&server, &mcp_name, arguments) => {
                    r.map_err(ToolFailure::message)?
                }
            };

            // 提取结果内容
            let mut texts: Vec<String> = Vec::new();
            for block in &result.content {
                match block {
                    rmcp::model::ContentBlock::Text(t) => texts.push(t.text.clone()),
                    rmcp::model::ContentBlock::Resource(r) => {
                        let uri: &str = match &r.resource {
                            rmcp::model::ResourceContents::TextResourceContents { uri, .. } => uri,
                            rmcp::model::ResourceContents::BlobResourceContents { uri, .. } => uri,
                            _ => "unknown",
                        };
                        texts.push(format!("[resource: {uri}]"));
                    }
                    _ => {
                        texts.push(format!("[{:?}]", std::mem::discriminant(block)));
                    }
                }
            }
            let body = texts.join("\n");

            if result.is_error.unwrap_or(false) {
                Ok(native_result(serde_json::json!({ "error": body })))
            } else {
                // 尝试解析结构化内容
                if let Some(structured) = &result.structured_content {
                    if body.is_empty() {
                        return Ok(native_result(structured.clone()));
                    }
                }
                Ok(native_result(Value::String(body)))
            }
        })
    }
}

/// 为一个 MCP 服务器构建所有（已过滤的）工具包装。
pub fn build_callables(
    server: &MCPServerDef,
    mcp_tools: &[McpTool],
    manager: Arc<MCPManager>,
) -> Vec<Arc<dyn AgentTool>> {
    let filtered = filter_tools(mcp_tools, server);
    filtered
        .into_iter()
        .map(|mcp_tool| {
            let name = tool_name(&server.name, &mcp_tool.name);
            Arc::new(MCPTool::new(name, mcp_tool, server.clone(), Arc::clone(&manager)))
                as Arc<dyn AgentTool>
        })
        .collect()
}

/// MCP 工具提供者 — 工厂，从 `MCPManager` + 配置列表构建 MCP 工具集合。
pub struct MCPToolProvider {
    manager: Arc<MCPManager>,
    servers: Vec<MCPServerDef>,
}

impl MCPToolProvider {
    pub fn new(manager: Arc<MCPManager>, servers: Vec<MCPServerDef>) -> Self {
        Self { manager, servers }
    }

    /// 当前装载的 server 配置快照（仅调试/日志使用）。
    pub fn servers(&self) -> &[MCPServerDef] {
        &self.servers
    }

    /// 构建所有 MCP 工具（连接到每个服务器，获取工具列表，包装）。
    pub async fn build(&self) -> Vec<Arc<dyn AgentTool>> {
        let mut all_tools: Vec<Arc<dyn AgentTool>> = Vec::new();
        for server in &self.servers {
            if !server.enabled {
                continue;
            }
            match self.manager.tools(server).await {
                Ok(mcp_tools) => {
                    let tools = build_callables(server, &mcp_tools, Arc::clone(&self.manager));
                    all_tools.extend(tools);
                }
                Err(e) => {
                    warn!("failed to connect MCP server '{}': {e}", server.name);
                }
            }
        }
        all_tools
    }
}

use tracing::warn;

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
