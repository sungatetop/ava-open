//! MCP 管理服务层：封装 `ava-mcp::config` 全局 CRUD + `MCPManager` 连接池。
//!
//! - 配置 CRUD（全局 mcp.json）
//! - 连接生命周期（MCPManager 连接池，HTTP/stdio 通用）
//! - 端点层所需的 list/test/tools/disconnect 等能力
//!
//! 引擎侧接入 MCP 工具：
//! 1. 调用 [`Self::conns`] 获取共享连接池（`Arc<MCPManager>`）；
//! 2. 调用 [`Self::load_enabled_servers`] 获取已启用的 server 配置；
//! 3. 用 `ava_harness::mcp::MCPToolProvider::new(conns, servers).build().await`
//!    组装成 `Vec<Arc<dyn AgentTool>>`，注入主会话的 `extra_tools`。
//!    子智能体注册表（`registry_for_sub`）不接入 MCP，避免越权。

use std::path::PathBuf;
use std::sync::Arc;

use ava_harness::mcp::manager::MCPManager;
use ava_harness::mcp::{
    delete_global_server, load_mcp_servers, patch_global_server, put_global_server, read_global,
    MCPServerDef,
};

/// MCP 管理器：配置 CRUD（全局 mcp.json）+ 连接生命周期（MCPManager）。
pub struct McpManager {
    /// 连接池。
    conns: Arc<MCPManager>,
    workspace: PathBuf,
    workspace_trusted: bool,
}

impl McpManager {
    pub fn new(workspace: &std::path::Path, workspace_trusted: bool) -> Self {
        Self {
            conns: Arc::new(MCPManager::new()),
            workspace: workspace.to_path_buf(),
            workspace_trusted,
        }
    }

    /// 共享连接池（引擎装配 MCP 工具时复用）。
    pub fn conns(&self) -> Arc<MCPManager> {
        Arc::clone(&self.conns)
    }

    /// 按当前 workspace + 信任状态，读取并返回已启用的 server 列表。
    ///
    /// 这是 `load_mcp_servers` 的同参数薄封装；失败时读取侧会跳过并空列，所以本函数直接
    /// 返回 `Vec<MCPServerDef>`（不含 Result），调用方按 `is_empty()` 判断即可。
    pub fn load_enabled_servers(&self) -> Vec<MCPServerDef> {
        load_mcp_servers(Some(&self.workspace), self.workspace_trusted)
    }

    /// 所有已配置 server（含 enabled/transport）。
    pub fn list(&self) -> Vec<serde_json::Value> {
        let mut out: Vec<serde_json::Value> = read_global()
            .into_iter()
            .filter_map(|(name, raw)| {
                MCPServerDef::parse(&name, &raw).map(|def| {
                    serde_json::json!({
                        "name": def.name,
                        "transport": def.transport,
                        "command": def.command,
                        "args": def.args,
                        "url": def.url,
                        "enabled": def.enabled,
                        "include_tools": def.include_tools,
                        "exclude_tools": def.exclude_tools,
                    })
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        });
        out
    }

    /// 新增或覆盖一个全局 server。
    pub fn put(&self, name: &str, config: serde_json::Value) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("server name is required".into());
        }
        let def = MCPServerDef::parse(name, &config)
            .ok_or_else(|| "invalid server config".to_string())?;
        // 校验：stdio 必须有 command；http 必须有 url。
        if def.transport == "stdio" && def.command.is_none() {
            return Err("stdio server requires a command".into());
        }
        if def.transport == "http" && def.url.is_none() {
            return Err("http server requires a url".into());
        }
        put_global_server(name, config);
        Ok(())
    }

    /// 合并更新一个全局 server。返回 true 表示存在并更新。
    pub fn patch(&self, name: &str, changes: serde_json::Value) -> Result<bool, String> {
        Ok(patch_global_server(name, changes))
    }

    /// 删除一个全局 server 并关闭连接。返回 true 表示存在并删除。
    pub async fn delete(&self, name: &str) -> Result<bool, String> {
        let removed = delete_global_server(name);
        if removed {
            let _ = self.conns.aclose().await;
        }
        Ok(removed)
    }

    /// 连接测试：建立连接并列出工具。
    pub async fn test(&self, name: &str) -> serde_json::Value {
        let def = match self.def(name) {
            Some(d) => d,
            None => {
                return serde_json::json!({ "ok": false, "error": format!("unknown server: {name}") });
            }
        };
        match self.conns.tools(&def).await {
            Ok(tools) => serde_json::json!({ "ok": true, "tool_count": tools.len() }),
            Err(e) => serde_json::json!({ "ok": false, "error": e }),
        }
    }

    /// 返回某 server 的工具列表。
    pub async fn tools(&self, name: &str) -> Result<Vec<serde_json::Value>, String> {
        let def = self
            .def(name)
            .ok_or_else(|| format!("unknown server: {name}"))?;
        let tools = self.conns.tools(&def).await?;
        Ok(tools
            .into_iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                })
            })
            .collect())
    }

    /// 关闭某 server 的连接。
    pub async fn disconnect(&self) {
        self.conns.aclose().await;
    }

    fn def(&self, name: &str) -> Option<MCPServerDef> {
        read_global()
            .get(name)
            .and_then(|raw| MCPServerDef::parse(name, raw))
    }
}
