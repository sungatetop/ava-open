//! 插件模块：安装 / 列出 / 启用 / 卸载 / 配置 / 文档（遵循 Agent Plugins 1.0.0 规范）。
//!
//! 基于 rusqlite `DbPool` 与 axum HTTP 端点实现。组件发现采用「插件有什么就展示什么」策略：扫描插件根目录
//! 的 `skills/`、根 `mcp.json`、`agents/`、`resources/`，及 Codex `.app.json` apps。

pub mod manager;
pub mod model;
pub mod scan;
pub mod tools;

pub use manager::PluginManager;
pub use model::{
    validate_plugin_id, PluginComponent, PluginComponents, PluginError, PluginInfo,
    PluginMcpComponent, PluginMetadata, PluginRuntimeInfo,
};
pub use tools::{InstallPluginTool, ListAvailablePluginsTool};

/// 插件 mention 上下文（供会话 mention 注入使用）。
///
/// 除元信息外，携带插件实际
/// 暴露的技能与 MCP 服务器清单，便于主 Agent 在 mention 后直接获知可用能力
/// 及其位置，而非仅一个粗略的数量。
#[derive(Debug, Clone)]
pub struct PluginContext {
    /// 插件 ID（`plugin.json` 的 `id`）。
    pub id: String,
    /// 显示名（`displayName`，缺省回退 `name`）。
    pub name: String,
    /// 插件目录绝对路径。
    pub path: std::path::PathBuf,
    /// 插件文档路径（README.md / PLUGIN.md），不存在时为 `None`。
    pub doc_path: Option<std::path::PathBuf>,
    /// 插件含有的技能清单（名称 + 相对路径）。
    pub skills: Vec<PluginComponent>,
    /// 插件含有的 MCP 服务器清单（名称 + transport + 运行时名）。
    pub mcp_servers: Vec<PluginMcpComponent>,
    /// 插件含有的 Agent 预设清单（名称 + 相对路径）。
    pub agents: Vec<PluginComponent>,
    /// 插件含有的资源清单（名称 + 相对路径）。
    pub resources: Vec<PluginComponent>,
}
