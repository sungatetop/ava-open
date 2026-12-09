//! 会话级提问回填器：把引擎的 `AskUserQuestion` 提问回填到前端提问卡片。
//!
//! 引擎在 `handle_tool_calls` 中对 "AskUserQuestion" 走专用分支：emit
//! `QuestionRequested{message,schema}` 后调用注入的 `QuestionAsker::ask` 阻塞等待回答。
//! `WsQuestionAsker` 以 `tool_call_id` 为键，把每个待回答的 oneshot sender 存入 pending 表；
//! 前端经 `POST /v1/questions/answer` 回填回答（携带同一 `tool_call_id`），由
//! `answer` 方法取出 sender 并 send，从而解除引擎的 await。
//!
//! 设计要点：
//! - 与审批线（`WsApprover` / `POST /v1/approvals/reply`）完全分离，互不复用。
//! - 未注册 pending（如 tool_call_id 缺失 / 会话重连）一律返回空串，保证非交互安全。
//! - 无限等待用户回答（chat / group_chat / orchestration 三类使用方均为交互
//!   面，提问卡必达；无人值守会话由 `TeamUnattendedAsker` 承接，不走本实现）。
//!   run 被取消时 ask future 随 select 弃用，pending 条目残留至迟到回答或进程
//!   生命周期结束（量级极小，answer 迟到仅 send 失败无副作用）。
//! - `schema` 参数当前仅用于签名对齐（引擎传入提问工具参数 schema），可忽略。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{oneshot, Mutex};

use ava_harness::tools::ports::QuestionAsker;

/// 会话级 WS 提问回填器。
#[derive(Clone)]
pub struct WsQuestionAsker {
    /// 待回答表：tool_call_id -> oneshot sender。
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<String>>>>,
}

impl WsQuestionAsker {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 前端回填回答（`POST /v1/questions/answer` 入口）。
    ///
    /// 返回是否成功匹配到待回答的提问。
    pub async fn answer(&self, tool_call_id: &str, answer: String) -> bool {
        let sender = self.pending.lock().await.remove(tool_call_id);
        match sender {
            Some(sender) => {
                let _ = sender.send(answer);
                true
            }
            None => false,
        }
    }
}

impl Default for WsQuestionAsker {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl QuestionAsker for WsQuestionAsker {
    async fn ask(&self, _message: &str, _schema: &Value, tool_call_id: &str) -> String {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .await
            .insert(tool_call_id.to_string(), tx);

        // 无限等待回答；通道关闭（sender 被迟到清理移除）→ 空串兜底。
        rx.await.unwrap_or_default()
    }
}
