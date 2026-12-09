//! `Approver` → ACP `requestPermission` 委托（P2）。
//!
//! 当引擎在 prompt 回合内需要审批时，`DelegatingApprover` 把审批请求转发为 ACP
//! 客户端的 `session/request_permission` 请求，让 IDE 客户端参与审批。
//!
//! 由于 `run_turn` 运行在 `ConnectionTo::spawn` 创建的任务中（不在事件循环上），
//! 因此可以安全地使用 `block_task()` 等待客户端的审批响应。
//!
//! 同时保留 P0 的默认实现：`AllowAllPermissionEngine` / `DenyApprover`。

use std::sync::Arc;

use agent_client_protocol::role::acp::Client;
use agent_client_protocol::schema::v1::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    ToolCallUpdate, ToolCallUpdateFields,
};
use agent_client_protocol::ConnectionTo;
use async_trait::async_trait;
use serde_json::Value;

use ava_harness::tools::{
    ApprovalOutcome, Approver, Decision, PermissionEngine, PermissionRequest, ToolMetadata,
};

/// 放行所有工具（无审批）的权限引擎。
pub struct AllowAllPermissionEngine;

impl PermissionEngine for AllowAllPermissionEngine {
    fn evaluate(&self, _name: &str, _args: &Value, _meta: &ToolMetadata) -> Decision {
        Decision {
            allowed: true,
            needs_user: false,
            reason: "acp: allow all".into(),
        }
    }
}

/// 默认拒绝审批的审批器（非交互安全默认）。
pub struct DenyApprover;

#[async_trait]
impl Approver for DenyApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        ApprovalOutcome::Deny
    }
}

/// 把审批委托给 ACP 客户端（`session/request_permission`）的审批器。
///
/// 连接句柄在每次 prompt 开始时通过 [`set_connection`](Self::set_connection) 注入；
/// 在此之前（或连接丢失时）默认拒绝，保证非交互安全。
#[derive(Clone)]
pub struct DelegatingApprover {
    /// 所属 ACP 会话 id（会话创建后回填）。
    session_id: Arc<tokio::sync::RwLock<String>>,
    /// 当前活跃的 ACP 连接（prompt 期间注入）。
    conn: Arc<tokio::sync::RwLock<Option<ConnectionTo<Client>>>>,
}

impl DelegatingApprover {
    /// 新建审批器（会话 id 在创建后通过 [`set_session_id`](Self::set_session_id) 回填）。
    pub fn new() -> Self {
        Self {
            session_id: Arc::new(tokio::sync::RwLock::new(String::new())),
            conn: Arc::new(tokio::sync::RwLock::new(None)),
        }
    }

    /// 回填所属 ACP 会话 id。
    pub async fn set_session_id(&self, session_id: impl Into<String>) {
        *self.session_id.write().await = session_id.into();
    }

    /// 同步回填会话 id（仅用于创建阶段，无并发竞争）。
    pub fn set_session_id_sync(&self, session_id: impl Into<String>) {
        if let Ok(mut guard) = self.session_id.try_write() {
            *guard = session_id.into();
        }
    }

    /// 注入当前 prompt 的连接句柄（每次 prompt 开始时调用）。
    pub async fn set_connection(&self, cx: ConnectionTo<Client>) {
        *self.conn.write().await = Some(cx);
    }

    /// 清除连接句柄（prompt 结束时调用，避免跨回合复用失效连接）。
    pub async fn clear_connection(&self) {
        *self.conn.write().await = None;
    }
}

impl Default for DelegatingApprover {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Approver for DelegatingApprover {
    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        let conn = self.conn.read().await.clone();
        let Some(conn) = conn else {
            return ApprovalOutcome::Deny;
        };

        // 构造 ACP 工具调用更新与权限选项。
        let tool_call = ToolCallUpdate::new(
            request
                .tool_call_id
                .clone()
                .unwrap_or_else(|| "tool".to_string()),
            ToolCallUpdateFields::new()
                .title(request.tool_name.clone())
                .raw_input(request.arguments.clone()),
        );
        let options = vec![
            PermissionOption::new("allow_once", "允许一次", PermissionOptionKind::AllowOnce),
            PermissionOption::new(
                "allow_always",
                "始终允许",
                PermissionOptionKind::AllowAlways,
            ),
            PermissionOption::new("deny", "拒绝", PermissionOptionKind::RejectOnce),
        ];

        let req =
            RequestPermissionRequest::new(self.session_id.read().await.clone(), tool_call, options);

        match conn.send_request(req).block_task().await {
            Ok(resp) => match resp.outcome {
                RequestPermissionOutcome::Cancelled => ApprovalOutcome::Deny,
                RequestPermissionOutcome::Selected(sel) => match sel.option_id.0.as_ref() {
                    "allow_once" => ApprovalOutcome::Once,
                    "allow_always" => ApprovalOutcome::AlwaysTool,
                    _ => ApprovalOutcome::Deny,
                },
                // 非穷尽枚举：未知 outcome 一律拒绝。
                _ => ApprovalOutcome::Deny,
            },
            Err(_) => ApprovalOutcome::Deny,
        }
    }
}
