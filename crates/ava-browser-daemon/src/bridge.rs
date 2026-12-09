/**
 * BrowserBridge - 扩展连接管理与命令调度
 *
 * 核心职责：
 * 1. 管理 Chrome Extension 的 WebSocket 连接（单客户端模型）
 * 2. 维护 pending command 队列，将 HTTP 命令请求与 WebSocket 结果响应配对
 * 3. 提供 send_command() API 供 HTTP handler 调用
 */
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{oneshot, Mutex};
use tokio::time::{timeout, Duration};

/// 等待中的命令
struct PendingCommand {
    sender: oneshot::Sender<CommandResult>,
}

/// 命令结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// 发给扩展的命令消息
#[derive(Debug, Serialize)]
pub struct CommandMessage {
    pub id: String,
    pub action: String,
    pub params: serde_json::Value,
}

/// 扩展发来的消息
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub enum ExtMessage {
    #[serde(rename = "hello")]
    Hello {
        version: String,
        #[serde(rename = "contextId")]
        context_id: String,
    },
    #[serde(rename = "result")]
    Result {
        id: String,
        ok: bool,
        data: Option<serde_json::Value>,
        error: Option<String>,
        #[serde(rename = "errorCode")]
        error_code: Option<String>,
    },
    #[serde(rename = "log")]
    Log { level: String, text: String },
}

/// 浏览器桥接状态
pub struct BrowserBridge {
    /// 当前连接的扩展（单客户端）
    client: Mutex<Option<Arc<Mutex<ExtConnection>>>>,
    /// 等待中的命令
    pending: Mutex<HashMap<String, PendingCommand>>,
    /// 命令超时时间
    command_timeout_ms: u64,
    /// 关闭信号
    shutdown_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

/// 扩展连接（持有发送端）
pub struct ExtConnection {
    pub sender: tokio::sync::mpsc::UnboundedSender<String>,
    pub version: String,
    pub context_id: String,
    #[allow(dead_code)]
    pub connected_at: std::time::Instant,
}

impl BrowserBridge {
    pub fn new(command_timeout_ms: u64) -> Self {
        Self {
            client: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            command_timeout_ms,
            shutdown_tx: Mutex::new(None),
        }
    }

    /// 注册关闭信号发送端
    pub async fn set_shutdown_sender(&self, tx: tokio::sync::oneshot::Sender<()>) {
        let mut guard = self.shutdown_tx.lock().await;
        *guard = Some(tx);
    }

    /// 触发关闭
    pub async fn shutdown(&self) {
        let mut guard = self.shutdown_tx.lock().await;
        if let Some(tx) = guard.take() {
            let _ = tx.send(());
        }
    }

    /// 注册扩展连接
    pub async fn register_client(&self, conn: ExtConnection) {
        let version = conn.version.clone();
        let context_id = conn.context_id.clone();
        // 先取出旧连接（若存在），避免跨 await 持锁。
        let old = {
            let mut guard = self.client.lock().await;
            let old = guard.take();
            *guard = Some(Arc::new(Mutex::new(conn)));
            old
        };
        if let Some(old) = old {
            tracing::warn!("Replacing existing extension connection");
            let _ = old.lock().await.sender.send("__disconnect__".to_string());
        }
        tracing::info!(
            "Extension connected: v{}, context={}",
            version,
            context_id
        );
    }

    /// 断开扩展连接
    pub async fn disconnect_client(&self) {
        let old = {
            let mut guard = self.client.lock().await;
            guard.take()
        };
        if let Some(conn) = old {
            let _ = conn.lock().await.sender.send("__disconnect__".to_string());
            tracing::info!("Extension disconnected");
        }

        // 拒绝所有等待中的命令
        let pending = {
            let mut pending = self.pending.lock().await;
            std::mem::take(&mut *pending)
        };
        for (_id, cmd) in pending {
            let _ = cmd.sender.send(CommandResult {
                ok: false,
                data: None,
                error: Some("Extension disconnected".to_string()),
                error_code: Some("EXTENSION_DISCONNECTED".to_string()),
            });
        }
    }

    /// 处理来自扩展的消息
    pub async fn handle_message(&self, raw: &str) {
        match serde_json::from_str::<ExtMessage>(raw) {
            Ok(ExtMessage::Hello {
                version,
                context_id,
            }) => {
                tracing::info!("Extension hello: v{}, context={}", version, context_id);
                // Hello 处理在 register_client 中完成
            }
            Ok(ExtMessage::Result {
                id,
                ok,
                data,
                error,
                error_code,
            }) => {
                let mut pending = self.pending.lock().await;
                if let Some(cmd) = pending.remove(&id) {
                    let _ = cmd.sender.send(CommandResult {
                        ok,
                        data,
                        error,
                        error_code,
                    });
                } else {
                    tracing::warn!("Received result for unknown command: {}", id);
                }
            }
            Ok(ExtMessage::Log { level, text }) => match level.as_str() {
                "error" => tracing::error!("[Ext] {}", text),
                "warn" => tracing::warn!("[Ext] {}", text),
                _ => tracing::info!("[Ext] {}", text),
            },
            Err(e) => {
                tracing::warn!("Failed to parse extension message: {} - raw: {}", e, raw);
            }
        }
    }

    /// 发送命令给扩展并等待结果
    pub async fn send_command(
        &self,
        action: &str,
        params: serde_json::Value,
    ) -> Result<CommandResult, String> {
        // 检查扩展是否连接
        let conn = {
            let client = self.client.lock().await;
            match client.as_ref() {
                Some(c) => c.clone(),
                None => {
                    return Err("Extension not connected".to_string());
                }
            }
        };

        // 检查连接是否活跃
        {
            let c = conn.lock().await;
            if c.sender.is_closed() {
                return Err("Extension connection lost".to_string());
            }
        }

        // 创建命令
        let id = uuid::Uuid::new_v4().to_string();
        let msg = CommandMessage {
            id: id.clone(),
            action: action.to_string(),
            params,
        };
        let json = serde_json::to_string(&msg).map_err(|e| e.to_string())?;

        // 创建 oneshot channel 等待结果
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            pending.insert(id.clone(), PendingCommand { sender: tx });
        }

        // 发送命令
        {
            let c = conn.lock().await;
            c.sender
                .send(json)
                .map_err(|_| "Failed to send to extension".to_string())?;
        }

        // 等待结果（带超时）
        match timeout(Duration::from_millis(self.command_timeout_ms), rx).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => {
                // sender dropped
                let mut pending = self.pending.lock().await;
                pending.remove(&id);
                Err("Command channel closed".to_string())
            }
            Err(_) => {
                // timeout
                let mut pending = self.pending.lock().await;
                pending.remove(&id);
                Err(format!(
                    "Command timed out after {}ms",
                    self.command_timeout_ms
                ))
            }
        }
    }

    /// 查询状态
    pub async fn status(&self) -> BridgeStatus {
        let client = {
            let client = self.client.lock().await;
            client.clone()
        };
        let pending_count = {
            let pending = self.pending.lock().await;
            pending.len()
        };

        let (connected, version) = if let Some(conn) = client.as_ref() {
            let c = conn.lock().await;
            (true, Some(c.version.clone()))
        } else {
            (false, None)
        };

        BridgeStatus {
            extension_connected: connected,
            extension_version: version,
            pending_commands: pending_count,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct BridgeStatus {
    pub extension_connected: bool,
    pub extension_version: Option<String>,
    pub pending_commands: usize,
}
