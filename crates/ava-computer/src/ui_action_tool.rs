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

use crate::app_identity::{self, AppConsent, AppConsentGate};
use crate::native_result;
use crate::ui_backend;
use crate::ui_state::UiState;

/// `UiAction` 动作工具（操作外部软件，需审批）。
pub struct UiActionTool {
    state: Arc<UiState>,
    consent_gate: Option<AppConsentGate>,
}

impl UiActionTool {
    pub(crate) fn new(state: Arc<UiState>) -> Self {
        Self {
            state,
            consent_gate: None,
        }
    }

    /// 注入每应用授权查询：命中 `deny` 时直接短路，不执行也不弹审批卡（ADR-003 D5）。
    pub(crate) fn with_consent_gate(mut self, gate: AppConsentGate) -> Self {
        self.consent_gate = Some(gate);
        self
    }

    /// 目标元素所属应用的授权判定与身份键（无 gate / 无登记项 → `Unset`）。
    fn consent_of(&self, ref_id: u32) -> (AppConsent, Option<String>) {
        let Some(gate) = self.consent_gate.as_ref() else {
            return (AppConsent::Unset, None);
        };
        let Some(entry) = self.state.entry(ref_id) else {
            return (AppConsent::Unset, None);
        };
        let key = crate::app_discovery::app_key_of_pid(entry.pid);
        (gate(&key), Some(key))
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
                    "app_id": {
                        "type": "string",
                        "description": "Stable app id from ListApps (case-insensitive) that owns the ref. Provide it when you know the target app: it enables per-app permissions and skips repeated approval for apps the user already allowed."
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
        // consent 判定须在 ref 登记表读取后立即完成（执行前短路，省掉审批与实际操作）。
        let ref_id = arguments["ref"].as_u64().map(|id| id as u32);
        let (consent, app_key) = ref_id
            .map(|id| self.consent_of(id))
            .unwrap_or((AppConsent::Unset, None));
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            if consent == AppConsent::Deny {
                let key = app_key.unwrap_or_else(|| app_identity::UNKNOWN_APP_KEY.to_string());
                return Err(ToolFailure::message(app_identity::denied_message(&key)));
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

    let outcome = ui_backend::action(state, &action, ref_id, value, direction).await?;
    let mut data = json!({
        "action": action,
        "ref": ref_id,
        "pattern": outcome.pattern,
        "resolved": outcome.resolved,
        "verified": outcome.verified,
    });
    if let Some(note) = outcome.note {
        data["note"] = json!(note);
    }
    Ok(json!({ "ok": true, "data": data }))
}

#[cfg(test)]
#[path = "ui_action_tool_tests.rs"]
mod tests;
