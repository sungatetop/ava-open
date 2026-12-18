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
    /// 目标应用规范化授权键（`always_app` 落盘主键；仅带 `ref` 的调用由此补全，
    /// 见 ADR-018 D2）。
    pub app_key: Option<String>,
    /// 目标应用可执行文件路径（授权记录附带信息，便于用户辨识）。
    pub exe_path: Option<String>,
}

/// 待审批项：携带 tool_name 与命令，供「始终允许」决策写入会话级授权。
struct PendingEntry {
    tool_name: String,
    command: Option<String>,
    app_id: Option<String>,
    app_key: Option<String>,
    exe_path: Option<String>,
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
    /// 电脑操作审批目标识别器（ADR-018 D2）：注入后 `ref` / `window_title` 也能
    /// 反查出目标应用，不再要求模型携带 `app_id`。
    cua_targets: Option<ava_computer::CuaApprovalTargets>,
}

impl WsApprover {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            grants: Arc::new(RwLock::new(SessionGrants::new())),
            app_consent: None,
            cua_targets: None,
        }
    }

    /// 注入每应用授权查询（ADR-003 D7）：已授权应用在审批前直接放行。
    ///
    /// 仅对携带 `arguments.app_id` 的请求生效；只有窗口标题的请求无法确定
    /// 单一归属应用，仍需逐次审批。注入 [`Self::with_cua_targets`] 后该限制解除。
    pub fn with_app_consent(mut self, gate: ava_computer::AppConsentGate) -> Self {
        self.app_consent = Some(gate);
        self
    }

    /// 注入电脑操作审批目标识别器（ADR-018 D2）：由 `app_id` / `ref` / 窗口标题
    /// 反查目标应用，使应用级授权对只带 `ref` 的调用同样生效。
    pub fn with_cua_targets(mut self, targets: ava_computer::CuaApprovalTargets) -> Self {
        self.cua_targets = Some(targets);
        self
    }

    /// 电脑操作审批目标（未注入识别器 → [`CuaAskTarget::None`]）。
    fn cua_target_of(
        &self,
        request: &PermissionRequest,
    ) -> ava_computer::CuaAskTarget {
        self.cua_targets
            .as_ref()
            .map_or(ava_computer::CuaAskTarget::None, |targets| {
                targets.classify(&request.tool_name, &request.arguments)
            })
    }

    /// 待审批项的应用身份三元组（`app_id` / `app_key` / exe 路径）。
    ///
    /// 识别出目标应用时取反查结果（`always_app` 由此在仅有 `ref` 时也能落盘）；
    /// 否则退回参数里的 `app_id`（身份未知，不落盘）。
    fn cua_identity_fields(
        &self,
        request: &PermissionRequest,
    ) -> (Option<String>, Option<String>, Option<String>) {
        if let ava_computer::CuaAskTarget::App(identity) = self.cua_target_of(request) {
            let exe_path = Some(identity.exe_path).filter(|path| !path.is_empty());
            return (Some(identity.app_id), Some(identity.app_key), exe_path);
        }
        let app_id = request
            .arguments
            .get("app_id")
            .and_then(|v| v.as_str())
            .map(String::from);
        (app_id, None, None)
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
                app_key: entry.app_key.clone(),
                exe_path: entry.exe_path.clone(),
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
                    app_key: entry.app_key,
                    exe_path: entry.exe_path,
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
        let Some(gate) = self.app_consent.as_ref() else {
            return false;
        };
        // 每应用授权（ADR-018 D1/D2）：身份由识别器反查（`app_id` 快路径 → `ref`
        // 的 pid → 窗口标题），因此模型只带 `ref` 也能命中免批；只读动作在
        // `ApprovalBridge::effective_metadata` 已降级为免审批，这里再兜一次。
        // 未注入识别器时退回「只认 `arguments.app_id`」的旧语义。
        let app_key = match self.cua_target_of(request) {
            ava_computer::CuaAskTarget::App(identity) => identity.app_key,
            ava_computer::CuaAskTarget::ReadOnly => return true,
            _ => {
                let Some(app_id) = request.arguments.get("app_id").and_then(|v| v.as_str()) else {
                    return false;
                };
                match ava_computer::resolve_app_identity(app_id) {
                    Some(identity) => identity.app_key,
                    None => return false,
                }
            }
        };
        gate(&app_key) == ava_computer::AppConsent::Allow
    }

    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        // 会话级常驻授权优先：命中则直接放行（Once 语义），不进入 pending。
        if self.pre_approved(request).await {
            return ApprovalOutcome::Once;
        }

        let Some(tool_call_id) = request.tool_call_id.clone() else {
            return ApprovalOutcome::Deny;
        };

        let (app_id, app_key, exe_path) = self.cua_identity_fields(request);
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
                app_id,
                app_key,
                exe_path,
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
