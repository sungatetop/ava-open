//! `computer_use` 高层委派工具：将复杂桌面自动化任务委派给专用子智能体。
//!
//! 依赖 `SubAgentHost` 端口运行子智能体，不直接持有 LLM client / storage / session，
//! 避免 `ava-computer` 依赖业务层（ava-server）。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::agents::{SubAgentHost, SubAgentOptions};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::native_result;

/// 子智能体系统提示词：能力 + 操作准则 + 输出约束。
const COMPUTER_USE_SYSTEM_PROMPT: &str = "\
You are a desktop automation specialist. You control a real computer's mouse and keyboard \
to operate GUI applications and complete tasks.

## Operating rules
1. ALWAYS take a screenshot (`computer` action `screenshot`) before operating, to see the \
   current screen state.
2. Locate UI elements by pixel coordinates from the screenshot; use `mouse_move` then \
   `left_click` to interact.
3. After each operation, take another screenshot to verify the result before the next step.
4. Use `TodoWrite` to break the task into steps and track progress.
5. When the task is complete, summarize what was done and the final result.

## Output requirements
- Report concisely: the end state, what was accomplished, and any obstacles encountered.
- If the task cannot be completed, explain why clearly.
";

/// `computer_use` 委派工具。
pub struct ComputerUseTool {
    host: Arc<dyn SubAgentHost>,
}

impl ComputerUseTool {
    pub fn new(host: Arc<dyn SubAgentHost>) -> Self {
        Self { host }
    }
}

impl AgentTool for ComputerUseTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ComputerUse".into(),
            description: Some(
                "Delegate a complex desktop automation task to a specialized sub-agent that \
                 operates GUI applications (UI Automation semantic elements first, with \
                 screenshot + mouse/keyboard fallback) to complete the task. Provide a clear \
                 task_description of what to do on the computer."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_description": {
                        "type": "string",
                        "description": "The desktop task to perform, described in natural language."
                    }
                },
                "required": ["task_description"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "computer".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let host = Arc::clone(&self.host);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_action(&*host, &arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// 执行委派（错误保持 String，由原生 [`AgentTool::execute`] 统一归一 [`ToolFailure`]）。
async fn run_action(host: &dyn SubAgentHost, arguments: &Value) -> Result<Value, String> {
    let task = arguments["task_description"]
        .as_str()
        .ok_or("ComputerUse: 'task_description' is required")?
        .to_string();

    let result = host
        .run(
            &task,
            SubAgentOptions {
                agent_type: Some("computer-use".into()),
                system_prompt: Some(COMPUTER_USE_SYSTEM_PROMPT.into()),
                max_turns: Some(60),
                ..Default::default()
            },
            None,
        )
        .await?;

    Ok(json!({
        "agent": "computer-use",
        "agent_id": result.agent_id,
        "output": result.output,
        "tool_count": result.tool_count,
    }))
}