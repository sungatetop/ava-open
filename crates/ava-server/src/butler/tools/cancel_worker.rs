//! `cancel_worker` 工具（A1-2 中止监督）：按用户指令中止指定 worker 会话的
//! 当前回合。
//!
//! corrigibility 落地（调研笔记 §1.4）：run 级取消即终止，worker 无对抗面——
//! 中止复用 [`SessionService::interrupt`]（UI stop 同款：取消活跃 run 令牌 +
//! 清未决审批表，keepInbox 保留未注入队列）。**不预写台账**：
//! `RunEnd(outcome="interrupted")` 经既有 settle tap 回写 digest 并投递结算
//! 信件——台账单一事实源，避免双写竞态。

use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{butler_svc, text_result};
use crate::butler::roster::{RosterStore, WorkerStatus};
use crate::sessions::SessionService;

pub(super) struct CancelWorkerTool {
    svc: Weak<SessionService>,
    /// butler 座位分区（P5）：台账门禁读该分区。
    partition: Arc<UserPartition>,
}

impl CancelWorkerTool {
    pub(super) fn new(svc: Weak<SessionService>, partition: Arc<UserPartition>) -> Self {
        Self { svc, partition }
    }
}

impl AgentTool for CancelWorkerTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "cancel_worker".to_string(),
            description: Some(
                "Interrupt the current run of a specified worker session (routine supervision \
                 action, use when the user asks to stop a task). Only effective for workers \
                 registered as Running in the roster; after interruption its settlement letter \
                 is delivered as usual, and you must report the interruption reason to the user \
                 after consuming it."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "description": "Worker session id to interrupt (obtain via list_sessions)"
                    }
                },
                "required": ["session_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("butler")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let call = call.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolFailure::message("cancel_worker: cancelled"));
            }
            let svc = butler_svc(&self.svc, "cancel_worker")?;
            let Some(session_id) = super::arg_str(&call.arguments, "session_id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                return Err(ToolFailure::message(
                    "cancel_worker: missing session_id argument",
                ));
            };
            // 门禁：仅台账中 Running 的 worker 可中止——Provisioning 未准入、
            // Queued 无运行回合、终态（Failed/Settled）无可中止对象。
            let worker = RosterStore::new_in(&self.partition)
                .worker(&session_id)
                .map_err(|e| ToolFailure::message(format!("cancel_worker: failed to read roster: {e}")))?
                .ok_or_else(|| {
                    ToolFailure::message(format!(
                        "cancel_worker: session {session_id} is not in the butler roster (can only interrupt workers dispatched by yourself)"
                    ))
                })?;
            if worker.status != WorkerStatus::Running {
                return Err(ToolFailure::message(format!(
                    "cancel_worker: session {session_id} is {:?}, cannot interrupt (only running workers can be interrupted)",
                    worker.status
                )));
            }
            let title = worker.title;
            svc.interrupt(self.partition.as_ref(), &session_id)
                .await
                .map_err(|e| {
                    ToolFailure::message(format!("cancel_worker: interrupt failed: {e}"))
                })?;
            let text = format!(
                "Interruption sent to session {session_id} ({title}). Its settlement letter will be delivered as usual: \
                 after consuming it, use send_message_to_user(L2) to report the interruption reason to the user."
            );
            Ok(text_result(
                text,
                json!({ "session_id": session_id, "cancelled": true }),
            ))
        })
    }
}
