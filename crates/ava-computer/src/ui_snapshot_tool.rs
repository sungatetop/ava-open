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
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::native_result;
use crate::ui_backend;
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
}

impl UiSnapshotTool {
    pub(crate) fn new(state: Arc<UiState>) -> Self {
        Self { state }
    }
}

impl AgentTool for UiSnapshotTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UiSnapshot".into(),
            description: Some(
                "Read the Windows UI Automation tree of desktop applications as a numbered \
                 element list. Each line is `ref=<n> <ControlType> '<name>' [AutomationId=<id>] \
                 [bbox=[x,y,w,h]]` with indentation showing hierarchy. Use the returned refs \
                 with the UiAction tool to operate elements semantically. Call this before any \
                 UiAction, and again whenever the UI may have changed."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "enum": ["desktop", "window"],
                        "description": "'desktop' enumerates all visible top-level windows (default); 'window' targets one window by title substring."
                    },
                    "window_title": {
                        "type": "string",
                        "description": "Case-insensitive substring of the window title (required when target is 'window')."
                    },
                    "max_depth": {
                        "type": "integer",
                        "description": "Maximum tree depth to walk (default 8, max 16)."
                    },
                    "max_elements": {
                        "type": "integer",
                        "description": "Maximum number of elements returned (default 120, max 400)."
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

/// 执行快照（错误保持 String，由原生 [`AgentTool::execute`] 统一归一 [`ToolFailure`]）。
async fn run_action(state: &Arc<UiState>, arguments: &Value) -> Result<Value, String> {
    let target = match arguments["target"].as_str().unwrap_or("desktop") {
        "window" => TargetKind::Window,
        "desktop" => TargetKind::Desktop,
        other => return Err(format!("UiSnapshot: unknown target '{other}' (expected 'desktop' or 'window')")),
    };
    let window_title = arguments["window_title"]
        .as_str()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string);
    if target == TargetKind::Window && window_title.is_none() {
        return Err("UiSnapshot: 'window_title' is required when target is 'window'".into());
    }
    let max_depth = arguments["max_depth"]
        .as_u64()
        .unwrap_or(8)
        .clamp(1, 16) as u32;
    let max_elements = arguments["max_elements"]
        .as_u64()
        .unwrap_or(120)
        .clamp(1, 400) as usize;

    // desktop 模式后端不需要标题；window 模式标题必填已在上面校验。
    let window_title = match target {
        TargetKind::Window => window_title,
        TargetKind::Desktop => None,
    };
    let out = ui_backend::snapshot(state, window_title, max_depth, max_elements).await?;
    let data = if out.lines.is_empty() {
        json!({
            "tree": "",
            "element_count": 0,
            "truncated": false,
            "note": out.note,
        })
    } else {
        json!({
            "tree": out.lines.join("\n"),
            "element_count": out.lines.len(),
            "truncated": out.truncated,
        })
    };
    Ok(json!({ "ok": true, "data": data }))
}

#[cfg(test)]
#[path = "ui_snapshot_tool_tests.rs"]
mod tests;
