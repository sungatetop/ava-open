//! `resolve_approval` 工具（设计 §5.6 / D6）：以管家身份回填 worker 会话的
//! 未决审批（代批）。安全纪律：提示词软约束（允许/禁止/不确定即升级三条款）
//! + 高危硬护栏（§5.6 deny-by-default，在工具分类层强制）。工具仅暴露
//!   `approve(Once)` / `deny` 两档——不给但ler `always` 永久授权权。

use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::permission::ApprovalOutcome;
use ava_harness::tools::ToolMetadata;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::text_result;
use crate::approval::ws_approver::WsApprover;
use crate::session_run::SessionEvent;
use crate::sessions::SessionService;

pub(super) struct ResolveApprovalTool {
    svc: Weak<SessionService>,
    ws_approver: Arc<WsApprover>,
}

impl ResolveApprovalTool {
    pub(super) fn new(svc: Weak<SessionService>, ws_approver: Arc<WsApprover>) -> Self {
        Self { svc, ws_approver }
    }
}

impl AgentTool for ResolveApprovalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "resolve_approval".to_string(),
            description: Some("Resolve a pending approval of a worker session on the butler's behalf \
                          (proxy approval). Approve only when confirmed compliant with the safety \
                          discipline (the operation is within the proxy-approval allowlist and does \
                          not hit a high-risk hard guard); when uncertain or beyond authorization, \
                          always deny and remind the user to handle it manually via \
                          send_message_to_user(L4). Every proxy approval must include a reason for audit."
                .to_string()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tool_call_id": {
                        "type": "string",
                        "description": "Pending approval request id to resolve (from the worker session's approval letter)"
                    },
                    "decision": {
                        "type": "string",
                        "enum": ["approve", "deny"],
                        "description": "approve=allow this once (one-shot only, never grants permanent permission); deny=reject"
                    },
                    "reason": {
                        "type": "string",
                        "description": "Reason for the decision (proxy approvals must cite the safety discipline clause hit; kept for audit)"
                    }
                },
                "required": ["tool_call_id", "decision", "reason"]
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
                return Err(ToolFailure::message("resolve_approval: cancelled"));
            }
            let args: &Value = &call.arguments;
            let tool_call_id = super::arg_str(args, "tool_call_id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ToolFailure::message("resolve_approval: 'tool_call_id' is required")
                })?;
            let decision = super::arg_str(args, "decision")
                .ok_or_else(|| ToolFailure::message("resolve_approval: 'decision' is required"))?;
            let reason = super::arg_str(args, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ToolFailure::message("resolve_approval: 'reason' is required (approval/denial reason must be kept for audit)")
                })?;
            let outcome = match decision {
                "approve" => ApprovalOutcome::Once,
                "deny" => ApprovalOutcome::Deny,
                other => {
                    return Err(ToolFailure::message(format!(
                        "resolve_approval: unknown decision {other:?} (approve|deny)"
                    )));
                }
            };

            // 未决性前置判定：未知 id 在消费前即报错（peek 只读，不移除）。
            if self.ws_approver.peek(tool_call_id).await.is_none() {
                return Err(ToolFailure::message(format!(
                    "resolve_approval: pending approval {tool_call_id} does not exist (already resolved or timed out)"
                )));
            }

            // 高危硬护栏（§5.6 deny-by-default）：approve 回填前分类待审批项，
            // 命中 deny 清单一律拒绝——提示词纪律误判也越不过硬约束。升级路径
            // 由提示词引导（send_message_to_user L4 指路用户到 worker 会话处理）。
            if outcome == ApprovalOutcome::Once {
                if let Some(svc) = self.svc.upgrade() {
                    let guard_cfg = super::super::guard::load_config(&svc.data_dir());
                    if let Some(matched) = self.ws_approver.peek(tool_call_id).await {
                        if let Some(hit) = super::super::guard::classify(
                            &matched.tool_name,
                            matched.command.as_deref(),
                            &guard_cfg,
                        ) {
                            return Err(ToolFailure::message(format!(
                                "resolve_approval: approval {tool_call_id} (tool {}) hit a high-risk \
                                 hard guard ({}); proxy approval forbidden — use send_message_to_user(L4) \
                                 to direct the user to the approval card in that worker session",
                                matched.tool_name, hit.rule
                            )));
                        }
                    }
                }
            }

            // 回填审批桥 pending 表 + 清理会话未决审批清单 + 广播 `ApprovalResolved`
            // 终态（与 HTTP 路由同构，三调用成对；见 routes/approval.rs approval_reply）。
            let Some(matched) = self.ws_approver.reply(tool_call_id, outcome).await else {
                // peek 与 reply 之间被并发回填（如会话已取消收尾）。
                return Err(ToolFailure::message(format!(
                    "resolve_approval: pending approval {tool_call_id} does not exist (already resolved or cancelled)"
                )));
            };
            if let Some(svc) = self.svc.upgrade() {
                let outcome_wire = if outcome == ApprovalOutcome::Deny {
                    "denied"
                } else {
                    "approved"
                };
                let owners = svc.resolve_pending_by_call_id(tool_call_id);
                for owner in owners {
                    svc.send_session_event(
                        &owner,
                        SessionEvent::ApprovalResolved {
                            kind: "approval".to_string(),
                            key: tool_call_id.to_string(),
                            outcome: outcome_wire.to_string(),
                        },
                    );
                }
            }

            // 代批留痕（§5.6：每笔代批引用命中条款）。
            tracing::info!(
                tool_call_id = %tool_call_id,
                tool = %matched.tool_name,
                decision = %decision,
                reason = %reason,
                "butler 审批代批已回填",
            );
            Ok(text_result(
                format!(
                    "Approval {tool_call_id} resolved: {decision} (tool {}; reason: {reason})",
                    matched.tool_name
                ),
                json!({
                    "tool_call_id": tool_call_id,
                    "tool": matched.tool_name,
                    "decision": decision,
                    "reason": reason,
                }),
            ))
        })
    }
}
