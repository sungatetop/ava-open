//! `list_workspaces` 工具（工作空间盘点）：列出全部已注册工作空间（名称/
//! 路径/会话数）与数据目录缺省隔离区，标注当前激活工作空间，让管家在派发前
//! 能主动选择落点——用户说「在 XX 项目里建个会话」时无需依赖用户报路径。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::text_result;
use crate::butler::workspace_switch::{read_active_workspace, same_workspace};
use crate::workspaces::WorkspaceService;

pub(super) struct ListWorkspacesTool {
    workspaces: Arc<WorkspaceService>,
    /// 数据目录缺省隔离区路径（无激活工作空间时的落点）。
    default_workspace: String,
    /// butler 座位分区（P5）：工作空间列表按该分区读；`active_workspace.json`
    /// 为机器级文件，取 `partition.data_dir()`。
    partition: Arc<UserPartition>,
}

impl ListWorkspacesTool {
    pub(super) fn new(
        workspaces: Arc<WorkspaceService>,
        default_workspace: String,
        partition: Arc<UserPartition>,
    ) -> Self {
        Self {
            workspaces,
            default_workspace,
            partition,
        }
    }
}

impl AgentTool for ListWorkspacesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "list_workspaces".to_string(),
            description: Some(
                "List all registered workspaces (name/path/session count) and the default isolated \
                 area, marking the current active workspace (active=true). Use it before dispatching \
                 (create_session) to choose the task destination: use the active workspace path when \
                 the user says \"here/current project\", pass the project's path when specified, and \
                 for isolated tasks run create_workspace first and pass its path."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("butler")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let workspaces = Arc::clone(&self.workspaces);
        let default_workspace = self.default_workspace.clone();
        let active = read_active_workspace(self.partition.data_dir());
        let partition = Arc::clone(&self.partition);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolFailure::message("list_workspaces: cancelled"));
            }
            let infos = workspaces.list(&partition);
            let is_active = |path: &str| active.as_deref().is_some_and(|a| same_workspace(a, path));
            let details = json!({
                "workspaces": infos
                    .iter()
                    .map(|w| json!({
                        "id": w.id,
                        "name": w.name,
                        "path": w.path,
                        "session_count": w.session_count,
                        "active": is_active(&w.path),
                    }))
                    .collect::<Vec<Value>>(),
                "default_workspace": default_workspace,
                "active_workspace": active.clone(),
            });
            let active_hint = match active.as_deref() {
                Some(path) => format!("Active workspace: {path}"),
                None => "No active workspace selected".to_string(),
            };
            let text = if infos.is_empty() {
                format!(
                    "No registered workspaces yet. For isolated tasks run create_workspace first; \
                     if the user specified a project directory, pass its path directly to create_session. \
                     {active_hint}; without a workspace argument the task lands in the current active \
                     workspace (or the default isolated area when none selected: {default_workspace})"
                )
            } else {
                let mut text = format!("{} registered workspaces:", infos.len());
                for (i, w) in infos.iter().enumerate() {
                    let mark = if is_active(&w.path) { " (active)" } else { "" };
                    text.push_str(&format!(
                        "\n{}. {} — {} ({} sessions){mark}",
                        i + 1,
                        w.name,
                        w.path,
                        w.session_count
                    ));
                }
                text.push_str(&format!(
                    "\n{active_hint}; the create_session workspace argument accepts any path above; \
                     without a workspace argument the task lands in the current active workspace, \
                     or the default isolated area when none selected: {default_workspace}"
                ));
                text
            };
            Ok(text_result(text, details))
        })
    }
}
