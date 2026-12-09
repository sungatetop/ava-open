//! `RequestDirectory` 工具 — 请求授予目录。
//!
//! 真实处理在引擎/业务层（out-of-band 弹窗授权）。
//! 本实现作为 schema 载体 + 安全兜底：若已注入授权回调则授予新根，否则返回未授权。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查，执行体
//! 收口为 `run_request` 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use async_trait::async_trait;
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::finalize;
use crate::workspace::Workspace;

/// 目录授权回调（业务层可注入，例如经 GUI 弹窗）。
#[async_trait]
pub trait DirectoryGrant: Send + Sync {
    async fn request(&self, reason: &str, path: &str, writable: bool) -> bool;
}

pub struct RequestDirectory {
    workspace: Arc<Workspace>,
    /// 可选授权回调；为 None 时返回「不可用」。
    grant: Option<Arc<dyn DirectoryGrant>>,
}

impl RequestDirectory {
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace, grant: None }
    }

    pub fn with_grant(mut self, grant: Arc<dyn DirectoryGrant>) -> Self {
        self.grant = Some(grant);
        self
    }
}

impl AgentTool for RequestDirectory {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "RequestDirectory".into(),
            description: Some(
                "Ask the user to grant access to a directory (read-only or read-write) when the \
                 task needs files outside the directories you already have."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "description": "Why access is needed." },
                    "path": { "type": "string", "description": "Suggested path (optional)." },
                    "writable": { "type": "boolean", "description": "Whether write access is needed." }
                },
                "required": ["reason"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: true, category: "directory".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = Arc::clone(&self.workspace);
        let grant = self.grant.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_request(&workspace, grant, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// RequestDirectory 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_request(
    workspace: &Workspace,
    grant: Option<Arc<dyn DirectoryGrant>>,
    arguments: Value,
) -> Result<Value, String> {
    let reason = arguments.get("reason").and_then(Value::as_str).unwrap_or("").to_string();
    let path = arguments.get("path").and_then(Value::as_str).unwrap_or("").to_string();
    let writable = arguments.get("writable").and_then(Value::as_bool).unwrap_or(false);

    let Some(grant) = grant else {
        return Ok(json!({
            "granted": false,
            "error": "directory requests aren't available in this surface"
        }));
    };
    let granted = grant.request(&reason, &path, writable).await;
    if granted && !path.is_empty() {
        // 授予后加入授权根，后续工具可访问。
        workspace.grant(&path);
    }
    Ok(json!({ "granted": granted }))
}
