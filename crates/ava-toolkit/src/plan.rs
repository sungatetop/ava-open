//! `ProposePlan` 工具 — 向用户提出实现计划并请求批准。
//!
//! 真实审批由引擎在 `handle_tool_calls` 中对 `ProposePlan`
//! 走专用分支（emit `PlanProposed` 并调用注入的 `PlanApprover` 端口），本实现仅作为
//! schema 载体 + 安全兜底（无审批回调时返回「不可用」）。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：兜底体直接内联于 execute
//! 的 async 块（无外部依赖，取消语义同兜底返回）。

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::native::finalize;

pub struct ProposePlan;

impl ProposePlan {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ProposePlan {
    fn default() -> Self {
        Self
    }
}

impl AgentTool for ProposePlan {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "ProposePlan".into(),
            description: Some(
                "Present your implementation plan to the user for approval. Only available in \
                 plan mode. Use this once you have explored enough to commit to an approach: \
                 summarize what you'll change, in which files, and how you'll verify it. If \
                 approved, the session switches out of read-only plan mode and you implement \
                 the plan; if rejected, revise it using the feedback in the result. Don't start \
                 describing implementation steps as if you were doing them — propose first."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "The implementation plan: what to change, in which files, and how to verify. Leave empty to submit the current plan file content."
                    }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "planning".into(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        // 真实审批由引擎在 handle_tool_calls 中对 ProposePlan 走专用分支处理，
        // 本实现仅作为 schema 载体（不会被真正执行到；兜底返回「不可用」）。
        Box::pin(async move {
            Ok(finalize(json!({
                "approved": false,
                "error": "plan approval isn't available in this surface"
            })))
        })
    }
}

/// `EnterPlanMode` 工具 — 模型主动请求进入 plan 模式（只读规划阶段）。
///
/// 真实逻辑由引擎在 `handle_tool_calls`
/// 中对 `EnterPlanMode` 走专用分支（`PermissionRequired` 用户确认 +
/// `SessionContext::enter_plan_mode` 切模式），本实现仅作为 schema 载体 +
/// 安全兜底（无会话上下文时返回「不可用」）。
pub struct EnterPlanMode;

impl EnterPlanMode {
    pub fn new() -> Self {
        Self
    }
}

impl Default for EnterPlanMode {
    fn default() -> Self {
        Self
    }
}

impl AgentTool for EnterPlanMode {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "EnterPlanMode".into(),
            description: Some(
                "Enter plan mode for a complex, non-trivial task that benefits from exploration \
                 and design before any implementation. The session switches to a read-only \
                 planning phase: explore the codebase with read-only tools, design the \
                 approach, write the plan into the plan file, then call ProposePlan to submit \
                 it — the user approves whether to execute according to the plan at that \
                 point. Returns an error if already in plan mode; not available to sub-agents. \
                 Do NOT call this for simple tasks that need no planning."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {}
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "medium".into(),
            // 进入规划模式无需用户审批；审批点只有 ProposePlan（是否按规划执行）。
            requires_approval: false,
            category: "planning".into(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        // 真实逻辑由引擎在 handle_tool_calls 中对 EnterPlanMode 走专用分支处理，
        // 本实现仅作为 schema 载体（不会被真正执行到；兜底返回「不可用」）。
        Box::pin(async move {
            Ok(finalize(json!({
                "entered": false,
                "error": "plan mode entry isn't available in this surface"
            })))
        })
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
