//! `send_message_to_session` 工具（核心派发一件，设计 §5.2）：继续驱动已有
//! worker 会话——空闲/已结束自动续跑新回合；运行中由管家按 `mode` 自选投递
//! 策略：`queue` 排队等下一轮（缺省，不打断）/ `steer` 立即插话（下一步模型
//! 调用前注入）/ `restart` 中止当前回合并重启新回合。门禁：只允许驱动本管家
//! 派发并登记在台账的会话。

use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{butler_svc, text_result};
use crate::butler::roster::{RosterStore, WorkerStatus};
use crate::sessions::SessionService;

/// 续派投递策略（由管家在调用点选择）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeliveryMode {
    /// 排队等下一轮轮边界消费（缺省，不打断当前回合）。
    Queue,
    /// 立即插话：入队后提升为 steering，下一步模型调用前注入。
    Steer,
    /// 中止当前回合，本指令作为独立新回合重启。
    Restart,
}

impl DeliveryMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Steer => "steer",
            Self::Restart => "restart",
        }
    }

    fn force(self) -> bool {
        matches!(self, Self::Restart)
    }
}

pub(super) struct SendMessageTool {
    svc: Weak<SessionService>,
    /// butler 座位分区（P5）：台账门禁读该分区。
    partition: Arc<UserPartition>,
}

impl SendMessageTool {
    pub(super) fn new(svc: Weak<SessionService>, partition: Arc<UserPartition>) -> Self {
        Self { svc, partition }
    }
}

impl AgentTool for SendMessageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "send_message_to_session".to_string(),
            description: Some("Send a follow-up task instruction to the specified worker session (one \
                          dispatched by this butler and registered in the roster). Idle/finished \
                          sessions directly start a new run; for running sessions you choose the \
                          delivery strategy via mode: queue=wait in queue for the next round after \
                          the current run ends (default, non-interrupting); steer=inject immediately \
                          as steering before the next model call (for added constraints or urgent \
                          corrections); restart=interrupt the current run and restart a new run with \
                          this instruction (for direction-level errors that need a redo). Returns the \
                          actual delivery result."
                .to_string()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "description": "Target worker session id (must be a session dispatched by this butler via create_session)"
                    },
                    "task": {
                        "type": "string",
                        "description": "Task instruction (follow-up task, additional context, or correction)"
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["queue", "steer", "restart"],
                        "description": "Delivery strategy for running sessions: queue=wait for the next round (default); steer=inject as steering before the next step; restart=interrupt the current run and restart. For idle sessions all three are equivalent (directly continue). You decide based on urgency and whether the current run is still valid."
                    }
                },
                "required": ["session_id", "task"]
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
                return Err(ToolFailure::message("send_message_to_session: cancelled"));
            }
            let svc = butler_svc(&self.svc, "send_message_to_session")?;
            let args: &Value = &call.arguments;
            let sid = super::arg_str(args, "session_id")
                .ok_or_else(|| {
                    ToolFailure::message("send_message_to_session: 'session_id' is required")
                })?
                .trim()
                .to_string();
            let task = super::arg_str(args, "task")
                .ok_or_else(|| ToolFailure::message("send_message_to_session: 'task' is required"))?
                .trim()
                .to_string();
            if task.is_empty() {
                return Err(ToolFailure::message(
                    "send_message_to_session: task cannot be empty",
                ));
            }
            let mode = match super::arg_str(args, "mode").map(|m| m.trim().to_ascii_lowercase()) {
                None => DeliveryMode::Queue,
                Some(m) => match m.as_str() {
                    "queue" => DeliveryMode::Queue,
                    "steer" => DeliveryMode::Steer,
                    "restart" => DeliveryMode::Restart,
                    _ => {
                        return Err(ToolFailure::message(
                            "send_message_to_session: mode supports only queue / steer / restart",
                        ));
                    }
                },
            };

            // 门禁（D3 身份即授权的延续）：只驱动本管家派发的会话。
            let roster = RosterStore::new_in(&self.partition);
            let worker = roster
                .worker(&sid)
                .map_err(ToolFailure::message)?
                .ok_or_else(|| {
                    ToolFailure::message(format!(
                        "send_message_to_session: session {sid} is not in the butler roster (only sessions dispatched by this butler can be driven)"
                    ))
                })?;
            if worker.status == WorkerStatus::Failed {
                return Err(ToolFailure::message(format!(
                    "send_message_to_session: session {sid} has failed ({}), cannot be driven further",
                    worker.fail_reason.as_deref().unwrap_or("reason not recorded")
                )));
            }

            let outcome = svc
                .send_delegated(&self.partition, &sid, task, mode.force())
                .await
                .map_err(ToolFailure::message)?;

            // steer：运行中入队后立即提升为插话（下一步模型调用前注入）。
            // 提升失败降级保留排队（消息不丢），不作为工具失败。
            let mut promoted = false;
            let mut queued_note = String::new();
            if let (DeliveryMode::Steer, crate::sessions::SendOutcome::Queued { item_id }) =
                (mode, &outcome)
            {
                match svc.promote_steering(&self.partition, &sid, item_id).await {
                    Ok(true) => promoted = true,
                    Ok(false) => {
                        queued_note = " (run already wrapping up; will be consumed as the main input of the next round)".to_string();
                    }
                    Err(err) => {
                        tracing::warn!(session = %sid, item_id = %item_id, error = %err,
                            "send_message_to_session: 插话提升失败，保留排队");
                        queued_note = " (steering promotion failed; kept queued)".to_string();
                    }
                }
            }

            roster.mark_running(&sid).map_err(ToolFailure::message)?;

            let outcome_text = match &outcome {
                crate::sessions::SendOutcome::Started => "Started a new run".to_string(),
                crate::sessions::SendOutcome::Queued { .. } => {
                    if promoted {
                        "Running, steered (injected before the next model call)".to_string()
                    } else {
                        format!("Running, queued for the next round{queued_note}")
                    }
                }
                crate::sessions::SendOutcome::Forced => {
                    "Interrupted the current run; the instruction will restart as a new run"
                        .to_string()
                }
            };
            Ok(text_result(
                format!("Delivered to {sid}: {outcome_text}"),
                json!({
                    "session_id": sid,
                    "mode": mode.as_str(),
                    "outcome": match outcome {
                        crate::sessions::SendOutcome::Started => "started",
                        crate::sessions::SendOutcome::Queued { .. } => "queued",
                        crate::sessions::SendOutcome::Forced => "forced",
                    },
                    "promoted": promoted,
                }),
            ))
        })
    }
}
