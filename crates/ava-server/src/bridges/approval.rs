//! 审批桥：把 harness `before_tool_call` 钩子组装为会话审批流
//! （设计：`docs/ava-server/design/ava-m7-approval-design.md`）。
//!
//! 判定复用 [`crate::sessions::mode::SessionPermissionEngine`] 生产判定层
//! （manual/auto/full/custom/plan 五模式 + 规则预检），人工审批复用
//! `approval::WsApprover`；本模块只新增「钩子组装」薄层，无生产调用方
//! （M10 装配切换）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ava_computer::{CuaApprovalTargets, CuaAskTarget};
use ava_harness::hooks::{BeforeToolCall, BeforeToolCallInput, BeforeToolCallResult};
use ava_harness::tools::{
    ApprovalOutcome, ApprovalSubject, Approver, PermissionEngine, PermissionRequest, ToolMetadata,
};
use ava_providers::ToolCall;
use ava_toolkit::{SandboxEscalationDecision, SandboxEscalationRequest, SandboxEscalator};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::approval::reviewer::{AutoReview, ReviewDecision, ReviewInput, ReviewRecord};
use crate::sessions::{ApprovalTier, Capability, SessionPermissionEngine};

/// 审批请求下发通道。M10 由装配方接会话 WS 广播 + 未决审批表（页面刷新恢复）；
/// 测试注入收集器。保持类型化（`PermissionRequest`），信封序列化属 M10 适配层。
pub type ApprovalEmitter = Arc<dyn Fn(&PermissionRequest) + Send + Sync>;

/// 审批审计落盘通道（对齐 dsh `approval/asked` + `approval/decided` 成对审计：
/// `kind` ∈ `approval/asked` / `approval/decided`，payload 为单行 JSON）。
/// log-only 语义：notice item 不进模型上下文（历史重建跳过 Notice），仅会话
/// 回读/前端展示；无 sink（测试/极简装配）时静默跳过。
pub type ApprovalAuditSink = Arc<dyn Fn(&str, &Value) + Send + Sync>;

/// AI 审核结果下发通道（`ReviewRecord` → 会话广播 `approval_auto_reviewed`；
/// 前端据此展示「AI 已自动放行/拒绝/转人工」记录，不阻塞审批流）。
pub type ReviewEmitter = Arc<dyn Fn(&ReviewRecord) + Send + Sync>;

/// 审批桥：`before_tool_call` 钩子的宿主侧组装。
///
/// 持有判定层、工具元数据侧表、审批器、取消令牌与事件通道；经 [`ApprovalBridge::hook`]
/// 产出 harness 钩子闭包（clone `Arc` 捕获，`'static` future）。
pub struct ApprovalBridge {
    /// 会话权限判定层（`sessions/mode.rs` 既有生产组件，直接复用）。
    permissions: SessionPermissionEngine,
    /// 工具元数据侧表：`tool_name → metadata`（调用方经 `Tool::metadata()` 收集；
    /// 未知工具 `unwrap_or_default()` → Read/免审批）。
    ///
    /// 会话级构造（路径 A）为共享槽（[`ApprovalBridge::shared`]）：assemble 每次
    /// run 刷新槽，bridge 每次 `handle` 读当前值（per-run 工具面变化自动生效，
    /// 无需重建 bridge）；per-run 构造（[`ApprovalBridge::new`]）包成单值槽保持
    /// 快照语义（subagent / 测试兼容）。
    metadata: Arc<Mutex<HashMap<String, ToolMetadata>>>,
    /// 审批器（生产 = `WsApprover`；测试 = fake）。
    approver: Arc<dyn Approver>,
    /// 会话取消令牌槽：审批等待与取消竞速。per-run 构造为单值槽；会话级构造
    /// （路径 A）为「run-cancel 槽」——每次 run 设置新 token，`cancel_run` 置位
    /// 中止当前 run 的审批等待（driver 级取消分离，见 session_run 常驻设计）。
    cancel: Arc<Mutex<CancellationToken>>,
    /// 审批请求下发通道。
    emit: ApprovalEmitter,
    /// Deny 分支的阻断 reason（默认 "denied by user"；子代理超时桥经
    /// [`ApprovalBridge::with_deny_reason`] 覆写为超时语义，模型可见）。
    deny_reason: String,
    /// 审计落盘通道（None = 不落）。
    audit: Option<ApprovalAuditSink>,
    /// AI 审核器（None = 未启用；Auto 档 Exec/External 命中时先经其裁决）。
    auto_review: Option<Arc<AutoReview>>,
    /// 审核结果下发通道（None = 不下发）。
    review_emit: Option<ReviewEmitter>,
    /// 电脑操作审批目标识别器（None = 未装配桌面工具集：电脑操作走逐动作审批；
    /// 注入后启用只读动作豁免与应用级托管的身份反查，见 ADR-018）。
    cua_targets: Option<CuaApprovalTargets>,
}

impl ApprovalBridge {
    /// per-run 构造（快照语义；subagent / 测试兼容）：metadata 与 cancel 为
    /// 调用方一次性提供的确定值，内部包成单值共享槽统一存储形态。
    pub fn new(
        permissions: SessionPermissionEngine,
        metadata: HashMap<String, ToolMetadata>,
        approver: Arc<dyn Approver>,
        cancel: CancellationToken,
        emit: ApprovalEmitter,
    ) -> Self {
        Self {
            permissions,
            metadata: Arc::new(Mutex::new(metadata)),
            approver,
            cancel: Arc::new(Mutex::new(cancel)),
            emit,
            deny_reason: "denied by user".into(),
            audit: None,
            auto_review: None,
            review_emit: None,
            cua_targets: None,
        }
    }

    /// 会话级构造（路径 A 常驻 driver）：metadata 与 cancel 均为**跨 run 存活**
    /// 的共享槽——metadata 由 `assemble` 每次 run 刷新（bridge 每次 `handle` 读
    /// 当前值，工具面变化自动生效）；cancel 为 run-cancel 槽，每次 run 起始由
    /// 装配方写入新 token，`cancel_run` 置位中止当前 run（driver 级取消分离）。
    pub fn shared(
        permissions: SessionPermissionEngine,
        metadata: Arc<Mutex<HashMap<String, ToolMetadata>>>,
        approver: Arc<dyn Approver>,
        cancel: Arc<Mutex<CancellationToken>>,
        emit: ApprovalEmitter,
    ) -> Self {
        Self {
            permissions,
            metadata,
            approver,
            cancel,
            emit,
            deny_reason: "denied by user".into(),
            audit: None,
            auto_review: None,
            review_emit: None,
            cua_targets: None,
        }
    }

    /// 注入审计落盘通道（对齐 dsh：asked/decided 成对，静默放行不落）。
    pub fn with_audit(mut self, audit: ApprovalAuditSink) -> Self {
        self.audit = Some(audit);
        self
    }

    /// 注入 AI 审核器（Auto 档 Critical 调用先经其裁决，见
    /// [`crate::approval::reviewer`]）。
    pub fn with_auto_review(mut self, auto_review: Arc<AutoReview>) -> Self {
        self.auto_review = Some(auto_review);
        self
    }

    /// 注入审核结果下发通道。
    pub fn with_review_emit(mut self, emit: ReviewEmitter) -> Self {
        self.review_emit = Some(emit);
        self
    }

    /// 注入电脑操作目标识别器（ADR-018）：启用只读动作豁免（D3）与审批审计的
    /// `cua_kind` / `app_key` 留痕。不注入即维持逐动作审核（可回滚）。
    pub fn with_cua_targets(mut self, targets: CuaApprovalTargets) -> Self {
        self.cua_targets = Some(targets);
        self
    }

    /// 电脑操作审批目标（未注入识别器 → [`CuaAskTarget::None`]）。
    fn cua_target_of(&self, call: &ToolCall) -> CuaAskTarget {
        self.cua_targets
            .as_ref()
            .map_or(CuaAskTarget::None, |targets| {
                targets.classify(&call.name, &call.arguments)
            })
    }

    /// 审批目标主题（ADR-018 D4）：把识别结果翻译成通用 [`ApprovalSubject`]，
    /// 供审批卡展示「在操作什么」并按类别给出授权选项。
    fn subject_of(&self, call: &ToolCall) -> Option<ApprovalSubject> {
        let text = |key: &str| {
            call.arguments
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        match self.cua_target_of(call) {
            CuaAskTarget::App(identity) => Some(ApprovalSubject {
                kind: "app".into(),
                label: identity.app_id.clone(),
                app_id: Some(identity.app_id),
                exe_path: Some(identity.exe_path).filter(|path| !path.is_empty()),
            }),
            CuaAskTarget::SystemInput => Some(ApprovalSubject {
                kind: "system_input".into(),
                label: "系统级键鼠".into(),
                app_id: None,
                exe_path: None,
            }),
            CuaAskTarget::UnknownApp => {
                let app_id = text("app_id");
                let label = app_id
                    .clone()
                    .or_else(|| text("window_title"))
                    .unwrap_or_else(|| "未识别目标".into());
                Some(ApprovalSubject {
                    kind: "unknown_app".into(),
                    label,
                    app_id,
                    exe_path: None,
                })
            }
            CuaAskTarget::None | CuaAskTarget::ReadOnly => None,
        }
    }

    /// 会话级托管判定（ADR-018 D5/D6）：本会话已托管该应用，或已授予对应能力
    /// （系统键鼠 / 未知目标）时静默放行，不再逐次弹卡。
    ///
    /// 持久每应用授权由 [`Approver::pre_approved`] 覆盖；此处只覆盖会话内存态。
    /// `system_input_enabled` 仍是工具层硬门禁，本豁免只免除逐次询问。
    fn session_trusted(&self, call: &ToolCall) -> bool {
        let state = &self.permissions.state;
        // ADR-018 D1：应用/能力托管只在 `Auto` 档生效；`Manual` 用户显式选择逐次确认，
        // 不因会话内曾授予过信任而静默放行。
        if state.tier() != ApprovalTier::Auto {
            return false;
        }
        match self.cua_target_of(call) {
            CuaAskTarget::App(identity) => state.has_session_app(&identity.app_key),
            CuaAskTarget::SystemInput => state.has_capability(Capability::SystemInput),
            CuaAskTarget::UnknownApp => state.has_capability(Capability::UnknownAppTarget),
            CuaAskTarget::None | CuaAskTarget::ReadOnly => false,
        }
    }

    /// 落一条审批审计事件（无 sink 静默跳过）。
    fn audit_append(&self, kind: &str, payload: Value) {
        if let Some(audit) = &self.audit {
            audit(kind, &payload);
        }
    }

    /// 落 `approval/asked`（请求已下发，pending 决策）。
    fn audit_asked(&self, id: &str, call: &ToolCall, metadata: &ToolMetadata, reason: &str) {
        let target = self.cua_target_of(call);
        let mut payload = serde_json::json!({
            "id": id,
            "tool": call.name,
            "call_id": call.id,
            "risk": metadata.risk_level,
            "reason": reason,
        });
        // 电脑操作留痕（ADR-018 后果）：事后可回溯该卡片属于哪类目标、哪个应用。
        if target != CuaAskTarget::None {
            payload["cua_kind"] = Value::String(target.kind().to_string());
            if let CuaAskTarget::App(identity) = &target {
                payload["app_key"] = Value::String(identity.app_key.clone());
            }
        }
        self.audit_append("approval/asked", payload);
    }

    /// 落 `approval/decided`（决策已知：用户决策 / 取消；asked 必有 decided）。
    fn audit_decided(&self, id: &str, outcome: &str, reason: Option<&str>) {
        let mut payload = serde_json::json!({ "id": id, "outcome": outcome });
        if let Some(reason) = reason {
            payload["reason"] = Value::String(reason.to_string());
        }
        self.audit_append("approval/decided", payload);
    }

    /// 覆写 Deny 分支的阻断 reason（子代理 deny-after-timeout 桥用）。
    pub fn with_deny_reason(mut self, reason: String) -> Self {
        self.deny_reason = reason;
        self
    }

    /// 组装 harness `LoopHooks.before_tool_call` 钩子闭包。
    pub fn hook(self: &Arc<Self>) -> BeforeToolCall {
        let bridge = Arc::clone(self);
        Arc::new(move |input: BeforeToolCallInput| {
            let bridge = Arc::clone(&bridge);
            Box::pin(async move { bridge.handle(input.tool_call).await })
                as BoxFuture<'static, Option<BeforeToolCallResult>>
        })
    }

    /// 读取当前 run-cancel 令牌（会话级常驻：每次 run 写入新 token，`cancel_run`
    /// 置位中止当前 run 的审批等待；per-run 构造为固定值）。
    fn current_cancel(&self) -> CancellationToken {
        self.cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 解析工具调用的有效元数据（权限评估用）。
    ///
    /// `ExecuteDeferredTool` 为纯转发元工具，按 `arguments.tool_name` 查侧表取
    /// 内层元数据评估，避免低风险内层工具被元工具自身高风险逐次弹审批；内层
    /// 未知（未登记）失败关闭回退元工具自身元数据。其余直查侧表，未命中
    /// `unwrap_or_default()`（risk_level="" → `RiskClass::Read`）。
    fn effective_metadata(&self, call: &ToolCall) -> ToolMetadata {
        let mut metadata = {
            let metadata = self.metadata.lock().unwrap_or_else(PoisonError::into_inner);
            let wrapper = metadata.get(&call.name).cloned().unwrap_or_default();
            if call.name != "ExecuteDeferredTool" {
                wrapper
            } else {
                call.arguments
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .and_then(|name| metadata.get(name).cloned())
                    .unwrap_or(wrapper)
            }
        };
        // 只读电脑动作豁免（ADR-018 D3）：`screenshot` / `wait` / `cursor_position`
        // 不注入任何输入、不改变桌面状态，按低风险免审批处理。与 `ExecuteDeferredTool`
        // 转发同一机制（元数据层二次修正），避免只读观测也要打断用户。
        if self.cua_target_of(call) == CuaAskTarget::ReadOnly {
            metadata.risk_level = "low".into();
            metadata.requires_approval = false;
        }
        metadata
    }

    /// Auto 档下所有需审批调用均过 AI 闸门（ADR-020 D4：不再限定 Exec/External，
    /// CUA `UiAction` / WriteLocal 等同样受审；`Manual` 档用户显式要求逐次确认，
    /// 不走审核）。
    fn review_candidate(&self) -> Option<&Arc<AutoReview>> {
        let auto_review = self.auto_review.as_ref()?;
        (self.permissions.state.tier() == ApprovalTier::Auto).then_some(auto_review)
    }

    /// 钩子管线（分支映射表见设计 §5）。listener 路径（`ApprovalListener`）与
    /// hooks 双轨路径（`hook()` 闭包）共用；入参仅需要 `ToolCall`。
    pub(crate) async fn handle(&self, call: ToolCall) -> Option<BeforeToolCallResult> {
        let call = &call;
        let metadata = self.effective_metadata(call);
        let decision = self
            .permissions
            .evaluate(&call.name, &call.arguments, &metadata);
        // 放行：授权通过。
        if decision.allowed && !decision.needs_user {
            return None;
        }
        if !decision.needs_user {
            // denied：harness 契约要求 assistant/toolResult 配对完整，阻断以
            // is_error 工具结果落定、reason 对模型可见（设计 §5）。
            return Some(BeforeToolCallResult {
                block: true,
                reason: Some(decision.reason),
                terminate: false,
            });
        }
        // 需要用户审批：构造请求（tool_call_id 键控回填，与 WsApprover.reply 对齐）。
        let mut request = PermissionRequest {
            tool_name: call.name.clone(),
            arguments: call.arguments.clone(),
            reason: decision.reason.clone(),
            tool_call_id: Some(call.id.clone()),
            source_agent_id: None,
            subject: self.subject_of(call),
            suggest: None,
        };
        // 常驻授权前置检查：命中静默放行，
        // 不下发审批事件，避免已授权工具闪出审批卡。
        // 电脑操作的每应用授权属「托管」范畴（ADR-018 D1），仅 `Auto` 档生效：
        // `Manual` 档用户显式要求逐次确认，不因曾选过「总是允许此应用」而免批；
        // 非 CUA 调用（`always_tool` / `always_command`）不受此收窄影响。
        let managed_ok = self.permissions.state.tier() == ApprovalTier::Auto
            || matches!(self.cua_target_of(call), CuaAskTarget::None);
        if managed_ok && self.approver.pre_approved(&request).await {
            return None;
        }
        // 会话级托管（ADR-018 D5/D6）：本会话已托管该应用 / 已授予对应能力时
        // 静默放行，免去同一应用反复弹卡（只存内存，新会话重新询问一次）。
        if self.session_trusted(call) {
            return None;
        }
        // AI 审核（ADR-020 D1）：授权闸门，在弹卡之前运行——`allow` 静默放行
        // （不弹审批卡，审计 `auto-approved`）；`deny` 弹卡并附建议拒绝（用户终审）；
        // 失败 / 超时 / 输出无法解析弹卡转人工（fail-safe）。预授权与会话托管已在
        // 此前免批，不承担审核延迟（D4）。
        if let Some(auto_review) = self.review_candidate() {
            let started = std::time::Instant::now();
            let input = ReviewInput {
                tool_name: call.name.clone(),
                arguments: call.arguments.clone(),
                reason: decision.reason.clone(),
                risk_class: metadata.risk_class(),
                intent: auto_review.snapshot(),
            };
            let cancel = self.current_cancel();
            let reviewed = tokio::select! {
                _ = cancel.cancelled() => None,
                review = auto_review.reviewer.review(input) => Some(review),
            };
            let review = reviewed?;
            let latency = started.elapsed().as_millis() as u64;
            let review_id = ava_harness::transcript::next_uuid();
            match review {
                // 闸门放行：立即执行，不下发审批卡。
                Ok(ReviewDecision::Allow { risk }) => {
                    let record = ReviewRecord::allowed(
                        call.id.clone(),
                        call.name.clone(),
                        risk,
                        latency,
                    );
                    if let Some(emit) = &self.review_emit {
                        emit(&record);
                    }
                    self.audit_decided(&review_id, "auto-approved", Some("AI 审核放行"));
                    return None;
                }
                // 建议拒绝：卡片默认项指向「拒绝」，由用户终审。
                Ok(ReviewDecision::Deny { risk, reason }) => {
                    let record = ReviewRecord::denied(
                        call.id.clone(),
                        call.name.clone(),
                        risk,
                        reason.clone(),
                        latency,
                    );
                    if let Some(emit) = &self.review_emit {
                        emit(&record);
                    }
                    self.audit_decided(&review_id, "suggested-deny", Some(&reason));
                    request.suggest = Some("deny".into());
                    request.reason = format!("{} · AI 建议拒绝：{}", decision.reason, reason);
                }
                // 审核未完成：卡片照弹、无建议项，reason 前缀标注。
                Err(failure) => {
                    let record = ReviewRecord::failed(
                        call.id.clone(),
                        call.name.clone(),
                        failure.clone(),
                        latency,
                    );
                    if let Some(emit) = &self.review_emit {
                        emit(&record);
                    }
                    self.audit_decided(&review_id, "review-failed", Some(&failure));
                    request.reason = format!("{} · AI 审核未完成：{}", decision.reason, failure);
                }
            }
        }
        // 审计（对齐 dsh）：请求下发即落 asked，决策已知落 decided（id 配对）。
        let ask_id = ava_harness::transcript::next_uuid();
        self.audit_asked(&ask_id, call, &metadata, &request.reason);
        (self.emit)(&request);
        // 审批等待与取消令牌竞速：取消分支返回
        // `None` 交还 harness preflight 的复查取消（tools_exec.rs L211）以 abort
        // 结果落定，不在桥内伪造 denial。
        let cancel = self.current_cancel();
        let outcome = tokio::select! {
            _ = cancel.cancelled() => {
                // 回合取消即审批收敛：清理审批器登记（晚到回填一律 404，对齐
                // dsh abort 后 late answer 丢弃）；终态由会话层（interrupt /
                // RunEnd 清扫）统一广播 ApprovalResolved。
                self.approver.cancel(&call.id).await;
                self.audit_decided(&ask_id, "cancelled", None);
                return None;
            }
            outcome = self.approver.approve(&request) => outcome,
        };
        match outcome {
            ApprovalOutcome::Deny => {
                self.audit_decided(&ask_id, "rejected", Some(&self.deny_reason));
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(self.deny_reason.clone()),
                    terminate: false,
                })
            }
            // Once / AlwaysTool / AlwaysCommand：放行；AlwaysTool/AlwaysCommand 的
            // 常驻授权落库由 `WsApprover.reply` 既有路径完成。
            _ => {
                self.audit_decided(&ask_id, "allowed-once", None);
                None
            }
        }
    }

    /// 钩子强制提问路径：PreToolUse
    /// 钩子返回 Ask 决策时跳过放行旁路 / denied 直拒 / 常驻授权前置，直接下发
    /// 审批请求（理由优先钩子 `permissionDecisionReason`，回退判定层理由）；
    /// 取消竞速与拒绝分支语义同 [`Self::handle`]。
    pub(crate) async fn handle_forced(
        &self,
        call: ToolCall,
        hook_reason: Option<String>,
    ) -> Option<BeforeToolCallResult> {
        let call = &call;
        let metadata = self.effective_metadata(call);
        let decision = self
            .permissions
            .evaluate(&call.name, &call.arguments, &metadata);
        let reason = hook_reason.unwrap_or(decision.reason);
        let request = PermissionRequest {
            tool_name: call.name.clone(),
            arguments: call.arguments.clone(),
            reason: reason.clone(),
            tool_call_id: Some(call.id.clone()),
            source_agent_id: None,
            subject: self.subject_of(call),
            suggest: None,
        };
        // 审计同 handle：钩子 Ask 路径的 asked/decided 成对落盘。
        let ask_id = ava_harness::transcript::next_uuid();
        self.audit_asked(&ask_id, call, &metadata, &reason);
        (self.emit)(&request);
        let cancel = self.current_cancel();
        let outcome = tokio::select! {
            _ = cancel.cancelled() => {
                // 回合取消即审批收敛：清理审批器登记（晚到回填一律 404，对齐
                // dsh abort 后 late answer 丢弃）；终态由会话层（interrupt /
                // RunEnd 清扫）统一广播 ApprovalResolved。
                self.approver.cancel(&call.id).await;
                self.audit_decided(&ask_id, "cancelled", None);
                return None;
            }
            outcome = self.approver.approve(&request) => outcome,
        };
        match outcome {
            ApprovalOutcome::Deny => {
                self.audit_decided(&ask_id, "rejected", Some(&reason));
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(reason),
                    terminate: false,
                })
            }
            _ => {
                self.audit_decided(&ask_id, "allowed-once", None);
                None
            }
        }
    }
}

/// 宿主侧沙箱升级器（fail-closed 升级通道的宿主实现）：沙箱拒绝的命令经审批
/// 卡下发（emit）→ 审批器回执 → allowed-once / deny 映射 [`SandboxEscalationDecision`]。
///
/// 语义对齐 [`ApprovalBridge::handle`] 的审批段：pre_approved 静默放行检查 →
/// emit → 审批等待与取消令牌竞速（run-cancel 槽）→ 映射。审批载荷
/// `arguments.command` 携带原命令（`WsApprover.pre_approved` /
/// `reply` 的 AlwaysCommand 授权均以 `command` 为键），审批回执（Once /
/// AlwaysTool / AlwaysCommand）统一映射为 `AllowedOnce`（本命令直通重放
/// 一次）；deny → `Denied`（fail-closed）。
pub(crate) struct HostSandboxEscalator {
    /// 审批器（生产 = `WsApprover`；测试 = fake）。
    approver: Arc<dyn Approver>,
    /// 审批请求下发通道槽（`assemble` 期 emit 尚未可构造，宿主后续填入；
    /// 槽未填时 escalate fail-closed → Denied）。
    emit: Arc<OnceLock<ApprovalEmitter>>,
    /// 会话级 run-cancel 共享槽：审批等待与取消竞速（对齐 ApprovalBridge::shared）。
    cancel: Arc<Mutex<CancellationToken>>,
}

impl HostSandboxEscalator {
    /// 构造：审批器 + 下发通道槽 + run-cancel 共享槽（字段全为 `Arc`，装配方持有同源引用）。
    pub(crate) fn new(
        approver: Arc<dyn Approver>,
        emit: Arc<OnceLock<ApprovalEmitter>>,
        cancel: Arc<Mutex<CancellationToken>>,
    ) -> Self {
        Self {
            approver,
            emit,
            cancel,
        }
    }

    /// 审批载荷 tool_call_id（独立回填键；与原 shell 调用 id 区分）。
    fn call_id(&self, req: &SandboxEscalationRequest) -> String {
        match &req.tool_call_id {
            Some(id) => format!("{id}:escalation"),
            None => ava_harness::transcript::next_uuid(),
        }
    }
}

impl SandboxEscalator for HostSandboxEscalator {
    fn escalate<'a>(
        &'a self,
        req: &'a SandboxEscalationRequest,
    ) -> BoxFuture<'a, SandboxEscalationDecision> {
        Box::pin(async move {
            let request = PermissionRequest {
                tool_name: "SandboxEscalation".to_string(),
                arguments: serde_json::json!({ "command": req.command }),
                reason: req.denial_reason.clone(),
                tool_call_id: Some(self.call_id(req)),
                source_agent_id: None,
                subject: None,
                suggest: None,
            };
            // 常驻授权前置检查：命中静默放行，不下发审批卡（对齐 ApprovalBridge::handle）。
            if self.approver.pre_approved(&request).await {
                return SandboxEscalationDecision::AllowedOnce;
            }
            // 下发通道槽未填（emit 尚未接线）：fail-closed，拒绝升级。
            let Some(emit) = self.emit.get() else {
                return SandboxEscalationDecision::Denied;
            };
            (emit)(&request);
            let cancel = self
                .cancel
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let outcome = tokio::select! {
                _ = cancel.cancelled() => {
                    // 取消即收敛：清理审批器登记（晚到回填 404）；fail-closed 保持 Denied。
                    self.approver.cancel(&request.tool_call_id.clone().unwrap_or_default()).await;
                    ApprovalOutcome::Deny
                }
                outcome = self.approver.approve(&request) => outcome,
            };
            match outcome {
                ApprovalOutcome::Deny => SandboxEscalationDecision::Denied,
                // Once / AlwaysTool / AlwaysCommand：本命令直通重放一次
                //（常驻授权落库由 `WsApprover.reply` 既有路径完成）。
                _ => SandboxEscalationDecision::AllowedOnce,
            }
        })
    }
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod tests;
