//! `BrowserCommandRouter`：内置浏览器命令路由 + 结果回填。
//!
//! webview 由 `ava-app`（Tauri 薄壳）直接持有，`ava-server` 无法直接执行命令，
//! 只能**发起**命令并**等待**结果。本路由器经 WS 向前端下发命令（`browser_cmd_request`），
//! 前端执行后经 HTTP `POST /v1/browser/result` 回传，按 `request_id` 回填 oneshot，
//! 解除 Agent 工具的 `await`。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

use crate::browser_cmd::{BrowserCommand, BrowserDispatch, BrowserResult};

/// 命令执行等待超时：前端未响应则返回错误，避免引擎回合挂起。
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// 命令下发回调：向前端 WS 推送命令帧。
///
/// 由 `ava-server` 装配（经 `SessionService` 广播通道），返回是否成功投递。
pub type DispatchFn = Arc<
    dyn Fn(BrowserDispatch) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>
        + Send
        + Sync,
>;

/// 内置浏览器命令路由器。
#[derive(Clone)]
pub struct BrowserCommandRouter {
    /// 等待中的命令：request_id -> oneshot sender。
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<BrowserResult>>>>,
    /// 命令下发回调（经 WS 推送）。
    dispatch: DispatchFn,
}

impl BrowserCommandRouter {
    pub fn new(dispatch: DispatchFn) -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            dispatch,
        }
    }

    /// Agent 工具调用入口：向前端 WS 下发命令，并等待结果回填（超时 30s）。
    ///
    /// 返回 `BROWSER_NOT_AVAILABLE` 错误表示前端未连接/无活跃会话。
    pub async fn dispatch(
        &self,
        tab_id: &str,
        cmd: BrowserCommand,
    ) -> Result<BrowserResult, String> {
        let request_id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(request_id.clone(), tx);

        let kind = cmd.kind().to_string();
        let frame = BrowserDispatch {
            request_id: request_id.clone(),
            tab_id: tab_id.to_string(),
            cmd,
        };
        tracing::info!(%request_id, tab_id, kind, "browser_router: 下发命令 → 前端");
        let delivered = (self.dispatch)(frame).await;
        if !delivered {
            tracing::warn!(%request_id, tab_id, kind, "browser_router: 命令投递失败（桌面端未运行/未连接）");
            self.pending.lock().await.remove(&request_id);
            return Err(
                "浏览器不可用：Ava 桌面端未运行或未连接，请打开 Ava 桌面端后重试".to_string(),
            );
        }

        let started = std::time::Instant::now();
        match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
            Ok(Ok(result)) => {
                tracing::info!(
                    %request_id,
                    tab_id,
                    kind,
                    ok = result.ok,
                    error = ?result.error,
                    data_len = result.data.as_ref().map(|d| d.to_string().len()).unwrap_or(0),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "browser_router: 命令完成（前端回填）"
                );
                Ok(result)
            }
            Ok(Err(_)) => {
                tracing::warn!(%request_id, tab_id, kind, "browser_router: 命令通道关闭（前端回填前 sender 被丢弃）");
                Err("浏览器命令通道关闭".to_string())
            }
            Err(_) => {
                tracing::warn!(%request_id, tab_id, kind, "browser_router: 等待前端结果超时（30s），移除 pending");
                self.pending.lock().await.remove(&request_id);
                Err("浏览器命令执行超时（30s）".to_string())
            }
        }
    }

    /// 前端经 HTTP 回传结果，按 `request_id` 回填 oneshot。
    ///
    /// 返回是否成功匹配到等待中的命令。
    pub async fn on_result(&self, request_id: &str, result: BrowserResult) -> bool {
        let sender = self.pending.lock().await.remove(request_id);
        match sender {
            Some(sender) => {
                tracing::info!(
                    %request_id,
                    ok = result.ok,
                    error = ?result.error,
                    data_len = result.data.as_ref().map(|d| d.to_string().len()).unwrap_or(0),
                    "browser_router: HTTP 回传匹配成功，回填 oneshot"
                );
                let _ = sender.send(result);
                true
            }
            None => {
                tracing::warn!(%request_id, "browser_router: HTTP 回传未匹配到等待中的命令（已超时移除或重复回传）");
                false
            }
        }
    }
}
