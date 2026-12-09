//! 会话级计划审批回填器：把 `ProposePlan` 计划回填到前端计划卡片。
//!
//! 装配交互层（`crate::assembly::interactive`）在执行 "ProposePlan" 时走专用
//! 分支：emit `PlanProposed{plan}` 后调用注入的 `PlanApprover::approve` 阻塞等待
//! 审批结果。`WsPlanApprover` 以 `plan` 为键，把每个待审批的 oneshot sender 存入
//! pending 表；前端经 `POST /v1/plan/reply` 回填决策（携带同一 `plan`），由
//! `reply` 方法取出 sender 并 send，从而解除执行流的 await。
//!
//! 设计要点：
//! - `PlanApprover::approve` 签名无 tool_call_id，故以 `plan` 文本为键（对齐
//!   `WsDirectoryRequester` 的简化设计）。
//! - 未注册 pending（如 plan 缺失 / 会话重连）一律返回 false，保证非交互安全。
//! - 等待**无时间超时**（对齐 dsh 无超时审批设计 + `WsQuestionAsker` 既有语义）：
//!   收敛于人工回填（reply）或回合取消（run 收尾清扫广播 cancelled）。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{oneshot, Mutex};

use ava_harness::tools::ports::{PlanApprover, PlanDecision};

/// 会话级 WS 计划审批回填器。
#[derive(Clone)]
pub struct WsPlanApprover {
    /// 待审批表：plan -> oneshot sender。
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<PlanDecision>>>>,
}

impl WsPlanApprover {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 前端回填审批决策（`POST /v1/plan/reply` 入口）。
    ///
    /// 返回是否成功匹配到待审批的计划。
    pub async fn reply(&self, key: &str, decision: PlanDecision) -> bool {
        let sender = self.pending.lock().await.remove(key);
        match sender {
            Some(sender) => {
                let _ = sender.send(decision);
                true
            }
            None => false,
        }
    }
}

impl Default for WsPlanApprover {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlanApprover for WsPlanApprover {
    async fn approve(&self, plan: &str) -> PlanDecision {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(plan.to_string(), tx);

        // 无限等待决策（对齐 dsh 无超时审批设计 + `WsQuestionAsker` 既有语义）：
        // 收敛于人工回填（reply）或回合取消（run 收尾清扫广播 cancelled）。
        // 通道关闭（登记被迟到清理移除）→ dismissed 兜底：无响应 ≠ 拒绝。
        rx.await.unwrap_or_else(|_| PlanDecision::dismissed())
    }
}
