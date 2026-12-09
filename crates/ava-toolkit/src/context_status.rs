//! `GetContextRemaining` 工具 — 查询当前上下文窗口余量。
//!
//! 让 Agent 在运行时感知上下文窗口状态并据此决策（收尾任务、控制输出规模、
//! 在压缩前保存关键状态）。真实数据由引擎在 `handle_tool_calls` 中对
//! `GetContextRemaining` 走专用分支直接读会话状态计算（执行点在引擎内，
//! 数据实时），本实现仅作为 schema 载体 + 安全兜底（无引擎时返回「不可用」）。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：兜底体直接内联于 execute
//! 的 async 块（无外部依赖，取消语义同兜底返回）。

use serde_json::json;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::native::finalize;

/// 上下文余量查询工具（schema 载体，无状态）。
pub struct GetContextRemaining;

impl GetContextRemaining {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GetContextRemaining {
    fn default() -> Self {
        Self
    }
}

impl AgentTool for GetContextRemaining {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "GetContextRemaining".into(),
            description: Some(
                "Check how much of the context window remains. Returns tokens used, the \
                 context window size, tokens left, the auto-compact threshold and the used \
                 percentage. Call this when a task is running long or before generating a \
                 very large output: if little remains, wrap up the current task instead of \
                 starting new work, keep outputs small, and make sure important state is \
                 durable (written to files) before the conversation is compacted."
                    .into(),
            ),
            input_schema: json!({ "type": "object", "properties": {} }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("context")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        // 真实逻辑由引擎在 handle_tool_calls 中对 GetContextRemaining 走专用分支处理，
        // 本实现仅作为 schema 载体（不会被真正执行到；兜底返回「不可用」）。
        Box::pin(async move {
            Ok(finalize(json!({
                "tokens_left": null,
                "error": "context status isn't available in this surface"
            })))
        })
    }
}

#[cfg(test)]
#[path = "context_status_tests.rs"]
mod tests;
