//! 权限放行：`PermissionEngine` 决策 + 审批结果与回调（工具执行前鉴权入口）。

use async_trait::async_trait;
use serde_json::Value;

use crate::tools::tool::ToolMetadata;

/// 权限决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    /// 是否需要用户审批。
    pub needs_user: bool,
    pub reason: String,
}

/// 权限引擎。
pub trait PermissionEngine: Send + Sync {
    fn evaluate(&self, tool_name: &str, arguments: &Value, metadata: &ToolMetadata) -> Decision;
}

/// 审批结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Once,
    AlwaysTool,
    AlwaysCommand,
    Deny,
}

/// 权限请求（审批的 out-of-band 载荷）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PermissionRequest {
    pub tool_name: String,
    pub arguments: Value,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// 发起请求的子智能体 id（权限桥接时由宿主注入，供审批 UI 展示来源徽标）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent_id: Option<String>,
}

/// 权限审批回调（out-of-band，业务层实现 —— 例如转为 Inbox item）。
#[async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome;

    /// 常驻授权前置检查：该请求已被会话级授权（如「始终允许该工具」）命中时返回
    /// `true`，宿主直接放行且**不再下发审批请求事件**，避免已授权工具闪出审批卡。
    /// 默认 `false`（无前置授权语义，走完整审批流程）。
    async fn pre_approved(&self, request: &PermissionRequest) -> bool {
        let _ = request;
        false
    }

    /// 回合取消/中止时清理该请求的待审批登记（若有）：登记移除后晚到回填一律
    /// 404——对齐 dsh abort 即 cancelled、late answer 丢弃语义。默认空实现
    /// （无登记表的直通型审批器无需清理）。
    async fn cancel(&self, tool_call_id: &str) {
        let _ = tool_call_id;
    }
}
