//! `mcp` — MCP (Model Context Protocol) 集成模块（收敛自 ava-mcp）。
//!
//! 提供 MCP 服务器配置管理、连接生命周期管理和工具集成。
//!
//! 基于 `rmcp` Rust SDK 实现。

pub mod config;
pub mod manager;
pub mod tool;

pub use config::{
    delete_global_server, global_mcp_path, load_mcp_servers, patch_global_server,
    put_global_server, read_global, MCPServerDef,
};
pub use manager::{extract_tool_result_text, MCPManager};
pub use tool::{build_callables, tool_name, MCPTool, MCPToolProvider};
