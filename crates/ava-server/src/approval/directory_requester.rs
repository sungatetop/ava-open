//! 会话级目录授权回填器：把引擎的 `RequestDirectory` 请求回填到前端授权卡片。
//!
//! 引擎在 `handle_tool_calls` 中对 "RequestDirectory" 走专用分支：调用注入的
//! `DirectoryRequester::request` 阻塞等待授权结果。`WsDirectoryRequester` 以 `path`
//! 为键，把每个待授权的 oneshot sender 存入 pending 表；前端经
//! `POST /v1/directory/reply` 回填决策（携带同一 `path`），由 `reply` 方法取出
//! sender 并 send，从而解除引擎的 await。
//!
//! 设计要点：
//! - 与审批线（`WsApprover` / `POST /v1/approvals/reply`）完全分离，互不复用。
//! - 未注册 pending（如 path 缺失 / 会话重连）一律返回 false，保证非交互安全。
//! - 等待**无时间超时**（对齐 dsh 无超时审批设计 + `WsQuestionAsker` 既有语义）：
//!   收敛于人工回填（reply）或回合取消（run 收尾清扫广播 cancelled）。
//! - `DirectoryRequester::request` 签名无 tool_call_id，故以 `path` 为键（并发同 path
//!   的请求可接受，对齐现有简化设计）。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{oneshot, Mutex};

use ava_harness::tools::ports::DirectoryRequester;

/// 会话级 WS 目录授权回填器。
#[derive(Clone)]
pub struct WsDirectoryRequester {
    /// 待授权表：path -> oneshot sender。
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

impl WsDirectoryRequester {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 前端回填授权决策（`POST /v1/directory/reply` 入口）。
    ///
    /// 返回是否成功匹配到待授权的请求。
    pub async fn reply(&self, key: &str, granted: bool) -> bool {
        let sender = self.pending.lock().await.remove(key);
        match sender {
            Some(sender) => {
                let _ = sender.send(granted);
                true
            }
            None => false,
        }
    }
}

impl Default for WsDirectoryRequester {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl DirectoryRequester for WsDirectoryRequester {
    async fn request(&self, _reason: &str, path: &str, _writable: bool) -> bool {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(path.to_string(), tx);

        // 无限等待授权（对齐 dsh 无超时审批设计）：收敛于人工回填（reply）
        // 或回合取消（run 收尾清扫广播 cancelled）。通道关闭（登记被迟到
        // 清理移除）→ false 兜底：非交互安全。
        rx.await.unwrap_or(false)
    }
}
