//! `approval` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use async_trait::async_trait;
use std::sync::Mutex;

use crate::approval::reviewer::{
    AutoReview, AutoReviewer, IntentSnapshot, ReviewDecision, ReviewInput, ReviewRecord, ReviewRisk,
};
use crate::sessions::{
    ApprovalTier, Capability, Rule, RuleBehavior, SessionModeState, SessionRuleSet, WorkflowState,
};
use futures_util::future::BoxFuture;

fn meta(level: &str) -> ToolMetadata {
    ToolMetadata {
        risk_level: level.into(),
        requires_approval: true,
        category: "test".into(),
    }
}

/// 审批请求收集器（断言 emit 时序与负载）。
type Emitted = Arc<Mutex<Vec<PermissionRequest>>>;

fn collector_emitter(collected: Emitted) -> ApprovalEmitter {
    Arc::new(move |request: &PermissionRequest| {
        collected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
    })
}

fn silent_emitter() -> ApprovalEmitter {
    Arc::new(|_: &PermissionRequest| {})
}

/// 固定决策 fake 审批器（可配置常驻授权前置命中与决策记录）。
struct FakeApprover {
    outcome: ApprovalOutcome,
    pre: bool,
    approvals: Mutex<Vec<PermissionRequest>>,
}

impl FakeApprover {
    fn new(outcome: ApprovalOutcome) -> Self {
        Self {
            outcome,
            pre: false,
            approvals: Mutex::new(Vec::new()),
        }
    }

    fn pre_approved_true(mut self) -> Self {
        self.pre = true;
        self
    }
}

#[async_trait]
impl Approver for FakeApprover {
    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        self.approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        self.outcome
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        self.pre
    }
}

/// 永久挂起审批器（取消竞速测试用）。
struct HangingApprover;

#[async_trait]
impl Approver for HangingApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        futures_util::future::pending().await
    }
}

fn bridge_with(
    mode: &str,
    metadata: HashMap<String, ToolMetadata>,
    approver: Arc<dyn Approver>,
) -> Arc<ApprovalBridge> {
    let state = Arc::new(mode_state(mode));
    Arc::new(ApprovalBridge::new(
        SessionPermissionEngine { state },
        metadata,
        approver,
        CancellationToken::new(),
        silent_emitter(),
    ))
}

/// legacy 模式字符串 → 两轴状态（plan 落工作流轴，其余落档位轴）。
fn mode_state(mode: &str) -> SessionModeState {
    let state = SessionModeState::new(ApprovalTier::from_tier_str(mode).unwrap_or_default());
    if mode == "plan" {
        state.set_workflow(WorkflowState::Plan);
    }
    state
}

fn call(name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: "c1".into(),
        name: name.into(),
        arguments,
    }
}

#[tokio::test]
async fn allowed_decision_passes_silently() {
    // full 模式全放行（含 high 风险）：不弹审批、不阻断。
    let bridge = bridge_with(
        "full",
        HashMap::new(),
        Arc::new(FakeApprover::new(ApprovalOutcome::Deny)),
    );
    assert!(bridge
        .handle(call("PowerShell", serde_json::json!({})))
        .await
        .is_none());
}

#[tokio::test]
async fn readonly_tool_passes_in_manual_mode() {
    // manual 模式：只读工具免审批直接放行（判定层 evaluate_manual）。
    let mut metadata = HashMap::new();
    metadata.insert("ReadFile".to_string(), meta("low"));
    let bridge = bridge_with(
        "manual",
        metadata,
        Arc::new(FakeApprover::new(ApprovalOutcome::Deny)),
    );
    assert!(bridge
        .handle(call("ReadFile", serde_json::json!({"path": "a.rs"})))
        .await
        .is_none());
}

#[tokio::test]
async fn denied_decision_blocks_with_decision_reason() {
    // plan 模式硬只读：WriteFile 非 plan 文件直接拒绝（needs_user=false），
    // 阻断 reason 直传判定层 reason（设计 §5 有意分叉：模型可见）。
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), meta("write"));
    let bridge = bridge_with(
        "plan",
        metadata,
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
    );
    let result = bridge
        .handle(call(
            "WriteFile",
            serde_json::json!({"path": "src/main.rs"}),
        ))
        .await
        .expect("blocked");
    assert!(result.block);
    assert_eq!(
        result.reason.as_deref(),
        Some("plan mode: only the plan file (.ava/plans/) may be edited")
    );
    assert!(!result.terminate);
}

#[tokio::test]
async fn rule_deny_blocks_and_rule_allow_passes() {
    // 规则预检经判定层生效：黑名单拒绝（阻断）、白名单放行（manual 模式下
    // write 工具命中 session grant）。
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), meta("write"));
    let permissions = SessionPermissionEngine {
        state: Arc::new(SessionModeState::new(ApprovalTier::Manual)),
    };
    permissions.state.set_rules(SessionRuleSet {
        rules: vec![
            Rule::tool("WriteFile", RuleBehavior::Allow),
            Rule::tool("PowerShell", RuleBehavior::Deny),
        ],
        risk_overrides: Default::default(),
    });
    let bridge = Arc::new(ApprovalBridge::new(
        permissions,
        metadata,
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
        CancellationToken::new(),
        silent_emitter(),
    ));
    assert!(bridge
        .handle(call("WriteFile", serde_json::json!({})))
        .await
        .is_none());
    let result = bridge
        .handle(call("PowerShell", serde_json::json!({})))
        .await
        .expect("blocked by deny rule");
    assert!(result.block);
    assert_eq!(result.reason.as_deref(), Some("custom: denied"));
}

#[tokio::test]
async fn deny_outcome_blocks_with_user_reason() {
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), meta("write"));
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let permissions = SessionPermissionEngine {
        state: Arc::new(SessionModeState::new(ApprovalTier::Manual)),
    };
    let bridge = Arc::new(ApprovalBridge::new(
        permissions,
        metadata,
        Arc::new(FakeApprover::new(ApprovalOutcome::Deny)),
        CancellationToken::new(),
        collector_emitter(Arc::clone(&emitted)),
    ));
    let result = bridge
        .handle(call("WriteFile", serde_json::json!({"path": "x"})))
        .await
        .expect("blocked");
    assert!(result.block);
    assert_eq!(result.reason.as_deref(), Some("denied by user"));
    assert!(!result.terminate);
    // 审批事件先于审批器调用下发，负载带 tool_call_id（回填键）。
    let emitted = emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].tool_name, "WriteFile");
    assert_eq!(emitted[0].tool_call_id.as_deref(), Some("c1"));
}

#[tokio::test]
async fn deny_reason_override_applies_to_deny_branch() {
    // with_deny_reason 覆写（P2-3 子代理 deny-after-timeout 桥）：Deny 分支
    // reason 用覆写值，默认 "denied by user" 被替换。
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), meta("write"));
    let permissions = SessionPermissionEngine {
        state: Arc::new(SessionModeState::new(ApprovalTier::Manual)),
    };
    let bridge = Arc::new(
        ApprovalBridge::new(
            permissions,
            metadata,
            Arc::new(FakeApprover::new(ApprovalOutcome::Deny)),
            CancellationToken::new(),
            silent_emitter(),
        )
        .with_deny_reason(
            "approval timed out and was auto-denied (subagent deny-after-timeout)".into(),
        ),
    );
    let result = bridge
        .handle(call("WriteFile", serde_json::json!({"path": "x"})))
        .await
        .expect("blocked");
    assert!(result.block);
    assert_eq!(
        result.reason.as_deref(),
        Some("approval timed out and was auto-denied (subagent deny-after-timeout)")
    );
    assert!(!result.terminate);
}

#[tokio::test]
async fn approved_outcomes_pass() {
    for outcome in [
        ApprovalOutcome::Once,
        ApprovalOutcome::AlwaysTool,
        ApprovalOutcome::AlwaysCommand,
    ] {
        let mut metadata = HashMap::new();
        metadata.insert("WriteFile".to_string(), meta("write"));
        let bridge = bridge_with("manual", metadata, Arc::new(FakeApprover::new(outcome)));
        assert!(
            bridge
                .handle(call("WriteFile", serde_json::json!({})))
                .await
                .is_none(),
            "{outcome:?} should pass"
        );
    }
}

#[tokio::test]
async fn pre_approved_hits_skip_emit_and_approve() {
    // 常驻授权命中：静默放行——不发审批事件、审批器未被调用。
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), meta("write"));
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let approver = Arc::new(FakeApprover::new(ApprovalOutcome::Deny).pre_approved_true());
    let permissions = SessionPermissionEngine {
        state: Arc::new(SessionModeState::new(ApprovalTier::Manual)),
    };
    let bridge = Arc::new(ApprovalBridge::new(
        permissions,
        metadata,
        approver,
        CancellationToken::new(),
        collector_emitter(Arc::clone(&emitted)),
    ));
    assert!(bridge
        .handle(call("WriteFile", serde_json::json!({})))
        .await
        .is_none());
    assert!(emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty());
}

#[tokio::test]
async fn cancel_race_returns_none() {
    // 取消令牌已触发：竞速取消分支胜出（挂起审批器永不就绪），
    // 返回 None 交还 harness 复查取消，不伪造 denial。
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), meta("write"));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let bridge = Arc::new(ApprovalBridge::new(
        SessionPermissionEngine {
            state: Arc::new(SessionModeState::new(ApprovalTier::Manual)),
        },
        metadata,
        Arc::new(HangingApprover),
        cancel,
        silent_emitter(),
    ));
    assert!(bridge
        .handle(call("WriteFile", serde_json::json!({})))
        .await
        .is_none());
}

/// 固定裁决的 fake 审核者（记录调用次数，验证闸门位次与免批短路）。
/// `Ok` 变体携带 `ReviewDecision`；`Err` 变体模拟审核失败（ADR-020 D1 fail-safe）。
struct StubReviewer {
    outcome: Result<ReviewDecision, String>,
    calls: Mutex<usize>,
}

impl StubReviewer {
    fn new(outcome: Result<ReviewDecision, String>) -> Arc<Self> {
        Arc::new(Self {
            outcome,
            calls: Mutex::new(0),
        })
    }

    fn calls(&self) -> usize {
        *self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl AutoReviewer for StubReviewer {
    fn review(&self, _input: ReviewInput) -> BoxFuture<'_, Result<ReviewDecision, String>> {
        *self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        let outcome = self.outcome.clone();
        Box::pin(async move { outcome })
    }
}

/// 装配带 AI 审核的 auto 档桥（PowerShell 为 Exec 风险：命中审核门槛）。
fn auto_bridge_with(
    tier: ApprovalTier,
    reviewer: Arc<StubReviewer>,
    approver: Arc<dyn Approver>,
    emitted: Emitted,
    records: Arc<Mutex<Vec<ReviewRecord>>>,
) -> Arc<ApprovalBridge> {
    let mut metadata = HashMap::new();
    metadata.insert("PowerShell".to_string(), meta("medium"));
    let bridge = ApprovalBridge::new(
        SessionPermissionEngine {
            state: Arc::new(SessionModeState::new(tier)),
        },
        metadata,
        approver,
        CancellationToken::new(),
        collector_emitter(emitted),
    )
    .with_auto_review(Arc::new(AutoReview {
        reviewer,
        intent: Arc::new(IntentSnapshot::default),
    }))
    .with_review_emit(Arc::new(move |record: &ReviewRecord| {
        records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record.clone());
    }));
    Arc::new(bridge)
}

#[tokio::test]
async fn auto_tier_reviewer_allow_passes_silently() {
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let records = Arc::new(Mutex::new(Vec::new()));
    // 闸门放行（ADR-020 D1）：low 风险静默执行，不弹审批卡、不经人工审批器。
    let reviewer = StubReviewer::new(Ok(ReviewDecision::Allow {
        risk: ReviewRisk::Low,
    }));
    let bridge = auto_bridge_with(
        ApprovalTier::Auto,
        Arc::clone(&reviewer),
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
        Arc::clone(&emitted),
        Arc::clone(&records),
    );
    // 写类命令（只读命令在判定层第 4 步直接放行，不会进入审核）。
    assert!(bridge
        .handle(call(
            "PowerShell",
            serde_json::json!({"command": "npm run build"})
        ))
        .await
        .is_none());
    assert_eq!(reviewer.calls(), 1);
    let emitted = emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(emitted.len(), 0, "allow 必须静默放行，不弹卡");
    let records = records
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(records.len(), 1, "放行仍需下发审核记录（前端透出）");
    assert_eq!(records[0].decision, "allow");
    assert_eq!(records[0].risk.as_deref(), Some("low"));
    assert_eq!(records[0].reason, "");
}

#[tokio::test]
async fn auto_tier_reviewer_deny_suggests_on_card() {
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let reviewer = StubReviewer::new(Ok(ReviewDecision::Deny {
        risk: ReviewRisk::Medium,
        reason: "与用户意图无关的破坏性操作".into(),
    }));
    // 人工审批器固定 Once：deny 弹卡由用户终审，AI 结论不直接阻断（ADR-020 D1）。
    let bridge = auto_bridge_with(
        ApprovalTier::Auto,
        reviewer,
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
        Arc::clone(&emitted),
        Arc::new(Mutex::new(Vec::new())),
    );
    assert!(bridge
        .handle(call(
            "PowerShell",
            serde_json::json!({"command": "rm -rf /"}),
        ))
        .await
        .is_none());
    let emitted = emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(emitted.len(), 1, "deny 弹卡建议拒绝");
    assert_eq!(emitted[0].suggest.as_deref(), Some("deny"));
    assert!(
        emitted[0].reason.contains("AI 建议拒绝")
            && emitted[0].reason.contains("与用户意图无关的破坏性操作"),
        "reason={}",
        emitted[0].reason
    );
}

#[tokio::test]
async fn auto_tier_reviewer_failure_asks_user_with_incomplete_prefix() {
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    // 审核失败 / 超时 / 无法解析：弹卡转人工，reason 前缀「AI 审核未完成：」（ADR-020 D1）。
    let reviewer = StubReviewer::new(Err("审核超时（5000ms）".into()));
    let bridge = auto_bridge_with(
        ApprovalTier::Auto,
        reviewer,
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
        Arc::clone(&emitted),
        Arc::new(Mutex::new(Vec::new())),
    );
    assert!(bridge
        .handle(call("PowerShell", serde_json::json!({"command": "npm i"})))
        .await
        .is_none());
    let emitted = emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(emitted.len(), 1);
    let reason = &emitted[0].reason;
    assert!(
        reason.contains("AI 审核未完成") && reason.contains("审核超时"),
        "reason={reason}"
    );
}

#[tokio::test]
async fn non_auto_tier_skips_reviewer() {
    // Manual 档：走人工审批，不触发审核（用户显式要求逐次确认，ADR-020 D4）。
    let reviewer = StubReviewer::new(Ok(ReviewDecision::Allow {
        risk: ReviewRisk::Low,
    }));
    let bridge = auto_bridge_with(
        ApprovalTier::Manual,
        Arc::clone(&reviewer),
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    assert!(bridge
        .handle(call("PowerShell", serde_json::json!({})))
        .await
        .is_none());
    assert_eq!(reviewer.calls(), 0);
}

#[test]
fn effective_metadata_resolves_side_table() {
    let mut metadata = HashMap::new();
    metadata.insert("PowerShell".to_string(), meta("medium"));
    metadata.insert("ExecuteDeferredTool".to_string(), meta("high"));
    metadata.insert("TextToImage".to_string(), meta("low"));
    let bridge = bridge_with(
        "auto",
        metadata,
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
    );

    // 普通工具直查侧表。
    let m = bridge.effective_metadata(&call("PowerShell", serde_json::json!({})));
    assert_eq!(
        (m.risk_level.as_str(), m.requires_approval),
        ("medium", true)
    );
    // ExecuteDeferredTool 解包内层元数据（低风险内层不被元工具 high 弹审批）。
    let deferred = call(
        "ExecuteDeferredTool",
        serde_json::json!({"tool_name": "TextToImage"}),
    );
    let m = bridge.effective_metadata(&deferred);
    assert_eq!((m.risk_level.as_str(), m.requires_approval), ("low", true));
    // 内层未知失败关闭：回退元工具自身元数据。
    let unknown_inner = call(
        "ExecuteDeferredTool",
        serde_json::json!({"tool_name": "Nope"}),
    );
    let m = bridge.effective_metadata(&unknown_inner);
    assert_eq!((m.risk_level.as_str(), m.requires_approval), ("high", true));
}

#[test]
fn effective_metadata_unknown_tool_falls_back_to_default() {
    // 未知工具 default（risk_level="" → Read、requires_approval=false）。
    let bridge = bridge_with(
        "auto",
        HashMap::new(),
        Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
    );
    let m = bridge.effective_metadata(&call("Mystery", serde_json::json!({})));
    assert!(m.risk_level.is_empty());
    assert!(!m.requires_approval);
}

/// 注入电脑操作目标识别器的审批桥（ADR-018）：`computer` / `UiAction` 均按高风险
/// 登记，用于验证只读豁免、会话托管与能力授权的免卡行为。
fn cua_bridge(
    _tier: ApprovalTier,
    state: Arc<SessionModeState>,
    emitted: Emitted,
) -> Arc<ApprovalBridge> {
    let mut metadata = HashMap::new();
    metadata.insert("computer".to_string(), meta("high"));
    metadata.insert("UiAction".to_string(), meta("high"));
    Arc::new(
        ApprovalBridge::new(
            SessionPermissionEngine { state },
            metadata,
            Arc::new(FakeApprover::new(ApprovalOutcome::Once)),
            CancellationToken::new(),
            collector_emitter(emitted),
        )
        .with_cua_targets(CuaApprovalTargets::default()),
    )
}

fn emitted_requests(emitted: &Emitted) -> Vec<PermissionRequest> {
    emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[tokio::test]
async fn read_only_computer_action_skips_card() {
    // ADR-018 D3：screenshot / wait / cursor_position 二次修正为 low 免批。
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let bridge = cua_bridge(
        ApprovalTier::Auto,
        Arc::new(SessionModeState::new(ApprovalTier::Auto)),
        Arc::clone(&emitted),
    );
    for action in ["screenshot", "wait", "cursor_position"] {
        assert!(bridge
            .handle(call("computer", serde_json::json!({ "action": action })))
            .await
            .is_none());
    }
    assert!(emitted_requests(&emitted).is_empty(), "只读动作不应弹卡");
}

#[tokio::test]
async fn system_input_asks_once_per_session() {
    // ADR-018 D5：无已授权目标应用的键鼠注入按会话能力询问一次。
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(SessionModeState::new(ApprovalTier::Auto));
    let bridge = cua_bridge(ApprovalTier::Auto, Arc::clone(&state), Arc::clone(&emitted));
    let args = serde_json::json!({ "action": "type", "text": "hi" });

    assert!(bridge.handle(call("computer", args.clone())).await.is_none());
    let asked = emitted_requests(&emitted);
    assert_eq!(asked.len(), 1, "首次键鼠注入应弹一张卡");
    assert_eq!(
        asked[0].subject.as_ref().map(|s| s.kind.as_str()),
        Some("system_input")
    );

    state.grant_capability(Capability::SystemInput);
    assert!(bridge.handle(call("computer", args)).await.is_none());
    assert_eq!(emitted_requests(&emitted).len(), 1, "授予能力后不再弹卡");
}

#[tokio::test]
async fn unknown_ui_target_asks_once_per_session() {
    // ADR-018 D6：目标身份不可识别（无 ref / 无 app_id）→ 会话能力 unknown_app。
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(SessionModeState::new(ApprovalTier::Auto));
    let bridge = cua_bridge(ApprovalTier::Auto, Arc::clone(&state), Arc::clone(&emitted));
    let args = serde_json::json!({ "ref": 7, "action": "click" });

    assert!(bridge.handle(call("UiAction", args.clone())).await.is_none());
    let asked = emitted_requests(&emitted);
    assert_eq!(asked.len(), 1, "未识别目标首次应弹一张卡");
    assert_eq!(
        asked[0].subject.as_ref().map(|s| s.kind.as_str()),
        Some("unknown_app")
    );

    state.grant_capability(Capability::UnknownAppTarget);
    assert!(bridge.handle(call("UiAction", args)).await.is_none());
    assert_eq!(emitted_requests(&emitted).len(), 1, "授予能力后不再弹卡");
}

#[tokio::test]
async fn manual_tier_ignores_session_trust() {
    // ADR-018 D1：托管只在 `Auto` 档生效，`Manual` 保持逐次确认。
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(SessionModeState::new(ApprovalTier::Manual));
    state.grant_capability(Capability::SystemInput);
    state.allow_session_app("notepad");
    let bridge = cua_bridge(ApprovalTier::Manual, state, Arc::clone(&emitted));

    let args = serde_json::json!({ "action": "type", "text": "hi" });
    assert!(bridge.handle(call("computer", args.clone())).await.is_none());
    assert_eq!(emitted_requests(&emitted).len(), 1, "manual 档逐次确认");
}
