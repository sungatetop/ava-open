//! `ListApps` 工具：枚举当前可见桌面应用（只读、免审批）。
//!
//! 输出每项 `{ app_id, title, pid, process_name, exe_path, window_count }`，
//! `app_id` 供 `UiSnapshot` 的 `app_id` 参数选目标应用。枚举与归组见
//! [`crate::app_discovery`]。

use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use ava_harness::tool::AgentTool;
use ava_harness::tool::AgentToolResult;
use ava_harness::tool::ToolFailure;
use ava_harness::tool::ToolProgressFn;
use ava_harness::tools::ToolMetadata;
use ava_providers::types::ToolCall;
use ava_providers::types::ToolDefinition;

use crate::app_discovery;
use crate::native_result;

/// `ListApps` 应用发现工具（只读、免审批）。
pub struct ListAppsTool;

impl ListAppsTool {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl AgentTool for ListAppsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListApps".into(),
            description: Some(
                "List the desktop applications that currently have visible top-level windows. \
                 Each entry has a stable `app_id` (derived from the executable name), a \
                 representative window `title`, the `pid`, `process_name`, `exe_path` and \
                 `window_count`. Use the returned `app_id` as the `app_id` argument of \
                 UiSnapshot to target that application instead of guessing window titles. \
                 Read-only; no approval needed."
                    .into(),
            ),
            input_schema: json!({ "type": "object", "properties": {}, "required": [] }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读枚举：免审批、可并行。
        ToolMetadata::low("computer")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run().await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// 枚举并序列化应用列表（空列表时附平台化诊断提示）。
async fn run() -> Result<serde_json::Value, String> {
    let apps = app_discovery::list_apps().await?;
    if apps.is_empty() {
        return Ok(json!({
            "ok": true,
            "data": {
                "app_count": 0,
                "apps": [],
                "note": empty_note(),
            }
        }));
    }
    Ok(json!({ "ok": true, "data": app_discovery::apps_json(&apps) }))
}

/// 空列表诊断提示（分平台）：Windows 指向 UIPI 提权问题，macOS 指向辅助功能
/// 权限未授予（AX 后端 M1：macOS 上窗口枚举本身无需权限，出现空列表多为
/// 特殊桌面会话/全屏 Space，提示权限是为后续语义操作铺路）。
fn empty_note() -> &'static str {
    if cfg!(target_os = "macos") {
        "No visible top-level windows were found. If this persists, check that ava has \
         Accessibility access (System Settings → Privacy & Security → Accessibility); \
         window-level screenshots additionally require Screen Recording access."
    } else {
        "No visible top-level windows were found. If the target app runs as administrator, UIPI may block enumeration from a non-elevated process — ask the user to restart ava as administrator."
    }
}

#[cfg(test)]
#[path = "list_apps_tool_tests.rs"]
mod tests;
