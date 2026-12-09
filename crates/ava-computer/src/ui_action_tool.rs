//! `UiAction` 工具：按 ref 重解析元素并执行语义动作。
//!
//! 动作映射由平台后端实现（Windows：UIA pattern；macOS：AX action / 属性写，
//! Phase 2 接入），缺 pattern 时坐标兜底（bbox 中心 + enigo）。ref 重解析失败
//! 时返回 stale 诊断文案，引导模型重新 `UiSnapshot`。本文件只做参数解析、
//! 校验与结果序列化。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::native_result;
use crate::ui_backend;
use crate::ui_state::UiState;

/// `UiAction` 动作工具（操作外部软件，需审批）。
pub struct UiActionTool {
    state: Arc<UiState>,
}

impl UiActionTool {
    pub(crate) fn new(state: Arc<UiState>) -> Self {
        Self { state }
    }
}

impl AgentTool for UiActionTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UiAction".into(),
            description: Some(
                "Perform a semantic action on a UI element from the latest UiSnapshot by its \
                 ref number. Actions map to UI Automation control patterns (click→Invoke, \
                 set_value→Value, toggle→Toggle, expand/collapse→ExpandCollapse, \
                 select→SelectionItem, scroll→Scroll, focus→SetFocus), falling back to \
                 synthesized mouse input only when a pattern is unavailable. Refs are valid \
                 for the latest snapshot; if the action reports a stale ref, take a new \
                 UiSnapshot first."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["click", "set_value", "toggle", "expand", "collapse", "select", "scroll", "focus"],
                        "description": "The semantic action to perform."
                    },
                    "ref": {
                        "type": "integer",
                        "description": "Element ref from the latest UiSnapshot output (e.g. 12 for 'ref=12')."
                    },
                    "value": {
                        "type": "string",
                        "description": "Text to set (required for 'set_value')."
                    },
                    "direction": {
                        "type": "string",
                        "enum": ["up", "down"],
                        "description": "Scroll direction (required for 'scroll')."
                    }
                },
                "required": ["action", "ref"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 操作外部软件：与 `computer` 一致的高风险 + 审批。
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
        let state = Arc::clone(&self.state);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_action(&state, &arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// 执行动作（错误保持 String，由原生 [`AgentTool::execute`] 统一归一 [`ToolFailure`]）。
async fn run_action(state: &Arc<UiState>, arguments: &Value) -> Result<Value, String> {
    let action = arguments["action"]
        .as_str()
        .ok_or("UiAction: 'action' is required")?
        .to_string();
    let ref_id = arguments["ref"]
        .as_u64()
        .ok_or("UiAction: 'ref' is required (an integer from UiSnapshot output)")? as u32;
    let value = arguments["value"]
        .as_str()
        .map(str::to_string)
        .filter(|value| !value.is_empty());
    let direction = arguments["direction"].as_str().map(str::to_string);

    if action == "set_value" && value.is_none() {
        return Err("UiAction: 'value' is required for set_value".into());
    }
    if action == "scroll" && !matches!(direction.as_deref(), Some("up") | Some("down")) {
        return Err("UiAction: 'direction' must be 'up' or 'down' for scroll".into());
    }

    let (pattern, resolved) = ui_backend::action(state, &action, ref_id, value, direction).await?;
    Ok(json!({
        "ok": true,
        "data": {
            "action": action,
            "ref": ref_id,
            "pattern": pattern,
            "resolved": resolved,
        }
    }))
}

#[cfg(test)]
#[path = "ui_action_tool_tests.rs"]
mod tests;
