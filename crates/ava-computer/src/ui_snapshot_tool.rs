//! `UiSnapshot` 工具：读取桌面应用 UI 树并产出带 ref 编号的文本快照。
//!
//! 观测主通道：每行 `ref=<n> <ControlType> '<name>'[ AutomationId=<id>][ bbox=[x,y,w,h]]`，
//! 缩进表层级；过滤自身进程、离屏与禁用元素。ref 与 [`crate::ui_state::UiState`]
//! 登记的纯数据标识符一一对应，供 `UiAction` 重解析执行语义动作。平台后端
//! （Windows UIA / macOS AX）经 [`crate::ui_backend`] 转发，本文件只做参数解析、
//! 校验与结果序列化。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ToolCall, ToolDefinition};

use crate::app_identity::{self, AppConsent, AppConsentGate};
use crate::native_result;
use crate::ui_backend::{self, SnapshotTarget};
use crate::ui_state::UiState;

/// 快照目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    Desktop,
    Window,
}

/// `UiSnapshot` 观测工具（只读、免审批）。
pub struct UiSnapshotTool {
    state: Arc<UiState>,
    consent_gate: Option<AppConsentGate>,
}

impl UiSnapshotTool {
    pub(crate) fn new(state: Arc<UiState>) -> Self {
        Self {
            state,
            consent_gate: None,
        }
    }

    /// 注入每应用授权查询：`app_id` 定向时命中 `deny` 直接短路（ADR-003 D5）。
    pub(crate) fn with_consent_gate(mut self, gate: AppConsentGate) -> Self {
        self.consent_gate = Some(gate);
        self
    }
}

impl AgentTool for UiSnapshotTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UiSnapshot".into(),
            description: Some(
                "Read the UI automation tree of desktop applications as a numbered element \
                 list (UIA on Windows, AX on macOS). Each line is `ref=<n> <ControlType> \
                 '<name>' [AutomationId=<id>] [bbox=[x,y,w,h]]` with indentation showing \
                 hierarchy. Use the returned refs with the UiAction tool to operate elements \
                 semantically. Call this before any UiAction, and again whenever the UI may \
                 have changed. Prefer calling ListApps first and targeting a specific app via \
                 'app_id' rather than guessing window titles."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "enum": ["desktop", "window"],
                        "description": "'desktop' enumerates all visible top-level windows (default); 'window' targets a specific app via 'app_id' (from ListApps) or a window title substring."
                    },
                    "app_id": {
                        "type": "string",
                        "description": "Stable app id returned by ListApps (case-insensitive). With target 'window', covers every top-level window of that app. Preferred over 'window_title'."
                    },
                    "window_title": {
                        "type": "string",
                        "description": "Case-insensitive substring of the window title. Use when target is 'window' and no app_id is available."
                    },
                    "max_depth": {
                        "type": "integer",
                        "description": "Maximum tree depth to walk (default 8, max 16)."
                    },
                    "max_elements": {
                        "type": "integer",
                        "description": "Maximum number of elements returned (default 120, max 400)."
                    },
                    "expand_menus": {
                        "type": "boolean",
                        "description": "Expand menu bars before walking so menu items appear in the tree (default false; Windows only — on macOS menu items are always readable and this flag is ignored). Menus are collapsed again after the snapshot; items close after an action."
                    }
                },
                "required": []
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读观测：免审批、可并行，避免每轮快照都弹审批卡。
        ToolMetadata::low("computer")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let state = Arc::clone(&self.state);
        let consent_gate = self.consent_gate.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_action(&state, &arguments, consent_gate.as_ref())
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// 执行快照（错误保持 String，由原生 [`AgentTool::execute`] 统一归一 [`ToolFailure`]）。
async fn run_action(
    state: &Arc<UiState>,
    arguments: &Value,
    consent_gate: Option<&AppConsentGate>,
) -> Result<Value, String> {
    let target = match arguments["target"].as_str().unwrap_or("desktop") {
        "window" => TargetKind::Window,
        "desktop" => TargetKind::Desktop,
        other => {
            return Err(format!(
                "UiSnapshot: unknown target '{other}' (expected 'desktop' or 'window')"
            ))
        }
    };
    let window_title = arguments["window_title"]
        .as_str()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string);
    let app_id = arguments["app_id"]
        .as_str()
        .map(str::trim)
        .filter(|app_id| !app_id.is_empty())
        .map(str::to_string);
    let max_depth = arguments["max_depth"].as_u64().unwrap_or(8).clamp(1, 16) as u32;
    let max_elements = arguments["max_elements"]
        .as_u64()
        .unwrap_or(120)
        .clamp(1, 400) as usize;
    // 菜单展开（ADR-012）：默认关闭——展开会改变界面状态且增加元素数，
    // 模型在需要操作菜单时显式开启。
    let expand_menus = arguments["expand_menus"].as_bool().unwrap_or(false);

    // window 模式优先用 app_id（来自 ListApps），退化到窗口标题子串。
    let snapshot_target = match target {
        TargetKind::Desktop => SnapshotTarget::Desktop,
        TargetKind::Window => match (app_id, window_title) {
            (Some(app_id), _) => SnapshotTarget::AppId(app_id),
            (None, Some(title)) => SnapshotTarget::WindowTitle(title),
            (None, None) => {
                return Err(
                    "UiSnapshot: 'window' target requires either 'app_id' (from ListApps) or 'window_title'"
                        .into(),
                )
            }
        },
    };
    // 每应用授权（ADR-003 D5）：仅 app_id 定向时校验，desktop/标题目标无单一归属应用。
    if let (Some(gate), SnapshotTarget::AppId(app_id)) = (consent_gate, &snapshot_target) {
        if let Some(app_key) = crate::app_discovery::app_key_of_app_id(app_id) {
            if gate(&app_key) == AppConsent::Deny {
                return Err(app_identity::denied_message(&app_key));
            }
        }
    }
    let out = ui_backend::snapshot(
        state,
        snapshot_target,
        max_depth,
        max_elements,
        expand_menus,
    )
    .await?;
    let data = if out.lines.is_empty() {
        json!({
            "tree": "",
            "element_count": 0,
            "truncated": false,
            "snapshot_id": out.snapshot_id,
            "note": out.note,
        })
    } else {
        json!({
            "tree": out.lines.join("\n"),
            "element_count": out.lines.len(),
            "truncated": out.truncated,
            "snapshot_id": out.snapshot_id,
        })
    };
    Ok(json!({ "ok": true, "data": data }))
}

#[cfg(test)]
#[path = "ui_snapshot_tool_tests.rs"]
mod tests;
