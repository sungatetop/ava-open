//! 会话级 WebSocket 审批器：把引擎的审批请求回填到前端审批卡片。
//!
//! 引擎在 `authorize` 中 emit `PermissionRequired` 后立即 `await approver.approve(&request)`。
//! `WsApprover` 以 `tool_call_id` 为键，把每个待审批请求的 oneshot sender 存入 pending 表；
//! 前端经 `POST /v1/approvals/reply` 回填决策（携带同一 `tool_call_id`），由
//! `reply` 方法取出 sender 并回填 `ApprovalOutcome`，从而解除引擎的 await。
//!
//! 设计要点：
//! - 未注册 pending（如 tool_call_id 缺失 / 会话重连 / 回合已取消）一律拒绝，保证非交互安全。
//! - `AlwaysTool` / `AlwaysCommand` 决策会写入会话级常驻授权 [`SessionGrants`]，
//!   后续同工具 / 同命令直接放行；`reply` 返回 [`ReplyMatch`] 供路由层同步落
//!   工作区规则（跨会话生效）。
//! - 审批等待**无时间超时**（对齐 dsh 无超时审批设计）：等待收敛于人工回填
//!   （`reply`）或回合取消（桥层 select 弃用本 future 后经 `cancel` 清理登记，
//!   晚到回填一律 404——abort 即 cancelled，晚到 answer 丢弃）。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{oneshot, Mutex, RwLock};

use ava_harness::tools::{ApprovalOutcome, Approver, PermissionRequest};

use crate::approval::SessionGrants;

/// 回填命中的待审批项信息：供路由层把「始终允许」决策落工作区规则。
#[derive(Debug, Clone)]
pub struct ReplyMatch {
    /// 工具名。
    pub tool_name: String,
    /// shell 命令（`AlwaysCommand` 决策落命令级授权 / 规则时使用）。
    pub command: Option<String>,
    /// 目标应用 `app_id`（`always_app` 决策落每应用授权时使用，ADR-003 D8）。
    pub app_id: Option<String>,
}

/// 待审批项：携带 tool_name 与命令，供「始终允许」决策写入会话级授权。
struct PendingEntry {
    tool_name: String,
    command: Option<String>,
    app_id: Option<String>,
    sender: oneshot::Sender<ApprovalOutcome>,
}

/// 会话级 WS 审批器。
#[derive(Clone)]
pub struct WsApprover {
    /// 待审批表：tool_call_id -> 待审批项。
    pending: Arc<Mutex<HashMap<String, PendingEntry>>>,
    /// 会话级常驻授权（AlwaysTool 落盘于此）。
    grants: Arc<RwLock<SessionGrants>>,
    /// 每应用授权查询（ADR-003 D7）：命中 allow 且调用带 `app_id` 时免批。
    app_consent: Option<ava_computer::AppConsentGate>,
}

impl WsApprover {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            grants: Arc::new(RwLock::new(SessionGrants::new())),
            app_consent: None,
        }
    }

    /// 注入每应用授权查询（ADR-003 D7）：已授权应用在审批前直接放行。
    ///
    /// 仅对携带 `arguments.app_id` 的请求生效；只有窗口标题的请求无法确定
    /// 单一归属应用，仍需逐次审批。
    pub fn with_app_consent(mut self, gate: ava_computer::AppConsentGate) -> Self {
        self.app_consent = Some(gate);
        self
    }

    /// 会话级常驻授权（供设置页读取 / 写入）。
    pub async fn grants(&self) -> SessionGrants {
        self.grants.read().await.clone()
    }

    /// 更新会话级常驻授权。
    pub async fn set_grants(&self, grants: SessionGrants) {
        *self.grants.write().await = grants;
    }

    /// 只读窥视待审批项（不移除）：butler 代批硬护栏（§5.6）在 `reply` 消费
    /// 前按工具/命令分类用——先 peek 分类，命中 deny 清单则不回填。
    pub async fn peek(&self, tool_call_id: &str) -> Option<ReplyMatch> {
        self.pending
            .lock()
            .await
            .get(tool_call_id)
            .map(|entry| ReplyMatch {
                tool_name: entry.tool_name.clone(),
                command: entry.command.clone(),
                app_id: entry.app_id.clone(),
            })
    }

    /// 前端回填审批决策（`POST /v1/approvals/reply` 入口）。
    ///
    /// 返回匹配到的待审批项（`None` 表示无匹配）。`AlwaysTool` / `AlwaysCommand`
    /// 决策写入会话级常驻授权，后续同工具 / 同命令直接放行。
    pub async fn reply(&self, tool_call_id: &str, decision: ApprovalOutcome) -> Option<ReplyMatch> {
        let entry = self.pending.lock().await.remove(tool_call_id);
        match entry {
            Some(entry) => {
                // 「始终允许」写入会话级常驻授权（Once 语义快路径）。
                match decision {
                    ApprovalOutcome::AlwaysTool => {
                        self.grants
                            .write()
                            .await
                            .allow_tool(entry.tool_name.clone());
                    }
                    ApprovalOutcome::AlwaysCommand => {
                        if let Some(command) = &entry.command {
                            self.grants.write().await.allow_command(command.clone());
                        }
                    }
                    _ => {}
                }
                let _ = entry.sender.send(decision);
                Some(ReplyMatch {
                    tool_name: entry.tool_name,
                    command: entry.command,
                    app_id: entry.app_id,
                })
            }
            None => None,
        }
    }
}

impl Default for WsApprover {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Approver for WsApprover {
    /// 常驻授权前置检查：命中会话级授权（工具 / 命令）直接放行，引擎跳过审批事件下发。
    ///
    /// 每应用授权（ADR-003 D7）：请求携带 `arguments.app_id` 且该应用已授权
    /// `allow` 时同样免批；仅带 `window_title` 的请求无单一归属应用，仍需审批。
    async fn pre_approved(&self, request: &PermissionRequest) -> bool {
        {
            let grants = self.grants.read().await;
            if grants.is_tool_allowed(&request.tool_name) {
                return true;
            }
            if request
                .arguments
                .get("command")
                .and_then(|v| v.as_str())
                .is_some_and(|c| grants.is_command_allowed(c))
            {
                return true;
            }
        }
        self.app_consent
            .as_ref()
            .zip(request.arguments.get("app_id").and_then(|v| v.as_str()))
            .and_then(|(gate, app_id)| {
                ava_computer::resolve_app_identity(app_id).map(|identity| gate(&identity.app_key))
            })
            .is_some_and(|consent| consent == ava_computer::AppConsent::Allow)
    }

    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        // 会话级常驻授权优先：命中则直接放行（Once 语义），不进入 pending。
        if self.pre_approved(request).await {
            return ApprovalOutcome::Once;
        }

        let Some(tool_call_id) = request.tool_call_id.clone() else {
            return ApprovalOutcome::Deny;
        };

        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(
            tool_call_id.clone(),
            PendingEntry {
                tool_name: request.tool_name.clone(),
                command: request
                    .arguments
                    .get("command")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                app_id: request
                    .arguments
                    .get("app_id")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                sender: tx,
            },
        );

        // 无时间超时：等待收敛于人工回填（reply）或回合取消（桥层 select 弃用
        // 本 future 后经 `cancel` 清理登记）。
        match rx.await {
            Ok(outcome) => outcome,
            // 通道关闭（登记被 `cancel` 清理，等待方已被弃用）→ 拒绝兜底，
            // 仅返回值完备性防御（正常取消路径本 future 已先被 drop）。
            Err(_) => ApprovalOutcome::Deny,
        }
    }

    /// 回合取消/中止时清理该请求的待审批登记（[`Approver::cancel`] 实现）：
    /// drop sender 使等待方收敛，晚到回填因条目已移除而 404——对齐 dsh
    /// abort 后 late answer 丢弃语义。
    async fn cancel(&self, tool_call_id: &str) {
        self.pending.lock().await.remove(tool_call_id);
    }
}

#[cfg(test)]
#[path = "ws_approver_tests.rs"]
mod tests;
