//! `MCPManager` — 异步 MCP 连接管理器。
//!
//! 设计要点：
//! 每个服务器在独立异步任务中打开传输 + 会话，保持连接直到关闭。
//! 工具调用通过 `call_tool` 从任意任务发送。

use std::collections::HashMap;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, Tool as McpTool,
};
use rmcp::service::{Peer, RunningService};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, serve_client};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock};

use crate::mcp::config::MCPServerDef;

/// 一个 MCP 连接（会话 + 工具列表）。
struct Conn {
    /// 保持 RunningService 存活（drop 时关闭连接）。
    _running: RunningService<RoleClient, ()>,
    /// Peer 用于工具调用（Clone 共享）。
    peer: Peer<RoleClient>,
    /// 缓存的工具列表。
    tools: Arc<Vec<McpTool>>,
}

/// MCP 连接管理器。
///
/// 持有所有已建立的服务器连接，按需连接、按名称调用。
pub struct MCPManager {
    /// 连接池（name -> Conn）。
    conns: RwLock<HashMap<String, Arc<Conn>>>,
    /// 确保每个服务器只连接一次的锁。
    connect_locks: Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
}

impl MCPManager {
    pub fn new() -> Self {
        Self {
            conns: RwLock::new(HashMap::new()),
            connect_locks: Mutex::new(HashMap::new()),
        }
    }

    /// 确保一个服务器已连接，返回其连接引用。
    async fn ensure_conn(&self, server: &MCPServerDef) -> Result<Arc<Conn>, String> {
        // 先检查是否已连接
        {
            let conns = self.conns.read().await;
            if let Some(conn) = conns.get(&server.name) {
                return Ok(Arc::clone(conn));
            }
        }

        // 获取/创建每个服务器的连接锁（防止并发多次连接同一服务器）
        let semaphore = {
            let mut locks = self.connect_locks.lock().await;
            locks
                .entry(server.name.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(1)))
                .clone()
        };

        let _permit = semaphore
            .acquire()
            .await
            .map_err(|e| format!("failed to acquire connect lock: {e}"))?;

        // 双重检查
        {
            let conns = self.conns.read().await;
            if let Some(conn) = conns.get(&server.name) {
                return Ok(Arc::clone(conn));
            }
        }

        // 建立连接
        let conn = self.connect(server).await?;
        let conn = Arc::new(conn);
        self.conns.write().await.insert(server.name.clone(), Arc::clone(&conn));
        Ok(conn)
    }

    /// 实际建立连接（区分 stdio 和 http 传输）。
    async fn connect(&self, server: &MCPServerDef) -> Result<Conn, String> {
        match server.transport.as_str() {
            "stdio" => self.connect_stdio(server).await,
            "http" => self.connect_http(server).await,
            other => Err(format!("unsupported transport: {other}")),
        }
    }

    /// 通过 stdio 启动本地进程连接。
    async fn connect_stdio(&self, server: &MCPServerDef) -> Result<Conn, String> {
        let command = server
            .command
            .clone()
            .ok_or_else(|| "stdio server requires a command".to_string())?;
        let mut cmd = build_stdio_command(&command);
        cmd.args(&server.args);
        if let Some(cwd) = &server.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in &server.env {
            cmd.env(k, v);
        }

        let transport =
            TokioChildProcess::new(cmd).map_err(|e| format!("failed to spawn process: {e}"))?;

        let running = serve_client((), transport)
            .await
            .map_err(|e| format!("failed to initialize stdio session: {e}"))?;

        let tools = running
            .list_tools(None)
            .await
            .map_err(|e| format!("failed to list tools: {e}"))?;

        let peer = (*running).clone();

        Ok(Conn {
            _running: running,
            peer,
            tools: Arc::new(tools.tools),
        })
    }

    /// 通过 Streamable HTTP 连接远程服务器。
    async fn connect_http(&self, server: &MCPServerDef) -> Result<Conn, String> {
        let url = server
            .url
            .clone()
            .ok_or_else(|| "http server requires a url".to_string())?;

        // 构建自定义 headers
        let mut config = StreamableHttpClientTransportConfig::with_uri(url.as_str());
        if !server.headers.is_empty() {
            let mut headers = HashMap::new();
            for (k, v) in &server.headers {
                let name = http::HeaderName::from_bytes(k.as_bytes())
                    .map_err(|e| format!("invalid header name '{k}': {e}"))?;
                let value = http::HeaderValue::from_str(v)
                    .map_err(|e| format!("invalid header value for '{k}': {e}"))?;
                headers.insert(name, value);
            }
            config = config.custom_headers(headers);
        }

        let transport = StreamableHttpClientTransport::from_config(config);

        let running = serve_client((), transport)
            .await
            .map_err(|e| format!("failed to initialize HTTP session: {e}"))?;

        let tools = running
            .list_tools(None)
            .await
            .map_err(|e| format!("failed to list tools: {e}"))?;

        let peer = (*running).clone();

        Ok(Conn {
            _running: running,
            peer,
            tools: Arc::new(tools.tools),
        })
    }

    /// 获取指定服务器的工具列表。
    pub async fn tools(&self, server: &MCPServerDef) -> Result<Vec<McpTool>, String> {
        let conn = self.ensure_conn(server).await?;
        Ok(conn.tools.as_ref().clone())
    }

    /// 调用指定服务器上的一个工具。
    pub async fn call(
        &self,
        server: &MCPServerDef,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<CallToolResult, String> {
        let conn = self.ensure_conn(server).await?;
        let args = arguments
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<serde_json::Map<_, _>>()
            })
            .unwrap_or_default();
        let params = CallToolRequestParams::new(tool_name.to_string()).with_arguments(args);
        let result = conn
            .peer
            .call_tool(params)
            .await
            .map_err(|e| format!("tool call failed: {e}"))?;
        Ok(result)
    }

    /// 关闭所有连接。
    pub async fn aclose(&self) {
        let conns = self.conns.write().await;
        // 直接 drop 所有连接，RunningService 的 Drop 实现会处理清理
        drop(conns);
        // 用新的空 map 替换
        *self.conns.write().await = HashMap::new();
    }

    /// 获取所有已连接的服务器名称。
    pub async fn connected_servers(&self) -> Vec<String> {
        self.conns.read().await.keys().cloned().collect()
    }
}

impl Default for MCPManager {
    fn default() -> Self {
        Self::new()
    }
}

/// 构建 stdio 子进程命令，处理 Windows 下 `.cmd`/`.bat` 脚本的兼容问题。
///
/// Windows 上 `npx`/`npm` 等命令实为 `.cmd` 批处理脚本，`tokio::process::Command`
/// 默认只查找 `.exe`，直接 spawn 会报 `program not found`。这里在 Windows 下将
/// 非可执行文件的命令交给 `cmd /C` 执行；Linux/macOS 直接使用原命令。
fn build_stdio_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        // 命令自身已是可执行文件（含扩展名/路径）时直接使用。
        let has_ext = std::path::Path::new(command)
            .extension()
            .map(|e| !e.is_empty())
            .unwrap_or(false);
        if !has_ext {
            let mut cmd = Command::new("cmd");
            cmd.arg("/C").arg(command);
            return cmd;
        }
    }
    Command::new(command)
}

/// 将 MCP 工具结果提取为字符串。
pub fn extract_tool_result_text(result: &CallToolResult) -> String {
    let mut texts: Vec<String> = Vec::new();
    for block in &result.content {
        match block {
            ContentBlock::Text(t) => texts.push(t.text.clone()),
            ContentBlock::Resource(r) => {
                let uri: &str = match &r.resource {
                    rmcp::model::ResourceContents::TextResourceContents { uri, .. } => uri,
                    rmcp::model::ResourceContents::BlobResourceContents { uri, .. } => uri,
                    _ => "unknown",
                };
                texts.push(format!("[resource: {uri}]"));
            }
            other => {
                texts.push(format!("[{other:?}]"));
            }
        }
    }
    texts.join("\n")
}