//! `mode` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use serial_test::serial;
use std::collections::HashMap;
use std::sync::Arc;

use ava_harness::tools::permission::PermissionEngine;
use ava_harness::tools::ports::{
    PlanApprover, PlanDecision, PlanMode, PlanVerdict, SessionContext,
};
use ava_harness::tools::ToolMetadata;
use ava_toolkit::sandbox::ExecModeSource;
use ava_toolkit::sandbox::SandboxExecMode;

use super::*;
use crate::sessions::rules::{Pattern, PermissionRuleStore, Rule, RuleBehavior, SessionRuleSet};

fn meta(level: &str) -> ToolMetadata {
    ToolMetadata {
        risk_level: level.into(),
        requires_approval: true,
        category: "test".into(),
    }
}

fn engine(tier: ApprovalTier) -> (Arc<SessionModeState>, SessionPermissionEngine) {
    let state = Arc::new(SessionModeState::new(tier));
    let e = SessionPermissionEngine {
        state: Arc::clone(&state),
    };
    (state, e)
}

fn plan_engine() -> (Arc<SessionModeState>, SessionPermissionEngine) {
    let (state, e) = engine(ApprovalTier::Auto);
    state.set_workflow(WorkflowState::Plan);
    (state, e)
}

#[test]
#[serial]
fn registry_two_axes_isolate_sessions() {
    let registry = SessionModeRegistry::default();
    registry.set_tier("s1", ApprovalTier::Full);
    registry.set_workflow("s1", WorkflowState::Plan);
    assert_eq!(registry.tier_of("s1"), ApprovalTier::Full);
    assert_eq!(registry.workflow_of("s1"), WorkflowState::Plan);
    // 未设置的会话独立（缺省 auto / normal）。
    assert_eq!(registry.tier_of("s2"), ApprovalTier::Auto);
    assert_eq!(registry.workflow_of("s2"), WorkflowState::Normal);
}

#[test]
#[serial]
fn session_context_enter_plan_mode_switches_workflow() {
    // 模型经 enter_plan_mode 主动进入：档位不变，工作流切 plan（对齐 claude-code setMode）。
    let state = SessionModeState::new(ApprovalTier::Manual);
    let ctx: &dyn SessionContext = &state;
    assert!(!ctx.is_plan_mode());
    ctx.enter_plan_mode();
    assert!(ctx.is_plan_mode());
    assert_eq!(state.workflow(), WorkflowState::Plan);
    assert_eq!(state.tier(), ApprovalTier::Manual);
}

#[test]
#[serial]
fn state_for_workspace_loads_rules_from_disk() {
    let tmp = std::env::temp_dir().join(format!("ava_perm_ws_{}", std::process::id()));
    // 预置规则文件。
    let store = PermissionRuleStore::new(tmp.clone());
    let rules = SessionRuleSet {
        rules: vec![Rule::tool("ReadFile", RuleBehavior::Allow)],
        risk_overrides: HashMap::new(),
    };
    store.save(&rules).unwrap();

    // 经 registry 按工作空间创建状态，应从磁盘加载规则。
    let registry = SessionModeRegistry::default();
    let state = registry.state_for_workspace("s1", &tmp);
    assert_eq!(state.rules().rules, rules.rules);

    // 同工作空间不同会话共享规则。
    let state2 = registry.state_for_workspace("s2", &tmp);
    assert_eq!(state2.rules().rules, rules.rules);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
#[serial]
fn state_set_rules_persists_to_workspace() {
    let tmp = std::env::temp_dir().join(format!("ava_perm_state_{}", std::process::id()));
    let store = PermissionRuleStore::new(tmp.clone());
    let state = SessionModeState::new_with_store(ApprovalTier::Custom, "perm-state-test", store);
    let rules = SessionRuleSet {
        rules: vec![Rule::tool("a", RuleBehavior::Allow)],
        risk_overrides: [("write".to_string(), false)].into_iter().collect(),
    };
    state.set_rules(rules.clone());
    // 内存生效。
    assert_eq!(state.rules().rules, rules.rules);
    // 落盘生效：新 store 从磁盘读回一致。
    let reloaded = PermissionRuleStore::new(tmp.clone()).load();
    assert_eq!(reloaded.rules, rules.rules);
    assert_eq!(reloaded.risk_overrides, rules.risk_overrides);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
#[serial]
fn engine_reads_live_tier_from_state() {
    let (state, e) = engine(ApprovalTier::Manual);
    // manual：写需审批。
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(!d.allowed);
    assert!(d.needs_user);
    // 热切换 full：立即放行。
    state.set_tier(ApprovalTier::Full);
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(d.allowed);
    assert!(!d.needs_user);
}

#[test]
#[serial]
fn manual_mode_requires_approval_for_write_tools() {
    let (_state, e) = engine(ApprovalTier::Manual);
    // 只读工具放行。
    let d = e.evaluate("ReadFile", &serde_json::json!({}), &meta("low"));
    assert!(d.allowed);
    assert!(!d.needs_user);
    // 非只读工具需审批。
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(!d.allowed);
    assert!(d.needs_user);
}

#[test]
#[serial]
fn auto_mode_intercepts_only_critical() {
    let (_state, e) = engine(ApprovalTier::Auto);
    // write 自动放行。
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(d.allowed);
    assert!(!d.needs_user);
    // exec/external 需审批。
    let d = e.evaluate("PowerShell", &serde_json::json!({}), &meta("medium"));
    assert!(!d.allowed);
    assert!(d.needs_user);
    let d = e.evaluate("WebFetch", &serde_json::json!({}), &meta("high"));
    assert!(!d.allowed);
    assert!(d.needs_user);
}

#[test]
#[serial]
fn full_mode_always_allows() {
    let (_state, e) = engine(ApprovalTier::Full);
    let d = e.evaluate("PowerShell", &serde_json::json!({}), &meta("high"));
    assert!(d.allowed);
    assert!(!d.needs_user);
}

#[test]
#[serial]
fn plan_mode_denies_write_tools() {
    let (_state, e) = plan_engine();
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(!d.allowed);
    assert!(!d.needs_user);
    let d = e.evaluate("ReadFile", &serde_json::json!({}), &meta("low"));
    assert!(d.allowed);
}

#[test]
#[serial]
fn plan_mode_allows_readonly_exploration_tools() {
    let (_state, e) = plan_engine();
    // 只读探索工具放行（对齐 claude-code plan 模式 isReadOnly 自动放行：
    // WebSearch/WebFetch 等只读工具在 plan 模式可用）。
    for tool in [
        "WebFetch",
        "DuckDuckGoSearch",
        "BingSearch",
        "AnalyzeImage",
        "GetGoal",
    ] {
        let d = e.evaluate(tool, &serde_json::json!({}), &meta("high"));
        assert!(d.allowed, "{tool} should be allowed in plan mode");
        assert!(!d.needs_user);
    }
}

#[test]
#[serial]
fn plan_mode_shell_passes_readonly_validation() {
    let (_state, e) = plan_engine();
    // 只读命令放行（白名单 + 只读校验）。
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "git log --oneline"}),
        &meta("medium"),
    );
    assert!(d.allowed);
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "cargo test 2>&1"}),
        &meta("medium"),
    );
    assert!(d.allowed);
    // 变更命令 / 白名单外程序拒绝。
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "git push origin main"}),
        &meta("medium"),
    );
    assert!(!d.allowed);
    assert!(!d.needs_user);
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "echo hi > out.txt"}),
        &meta("medium"),
    );
    assert!(!d.allowed);
    // 缺 command 参数时失败关闭。
    let d = e.evaluate("PowerShell", &serde_json::json!({}), &meta("medium"));
    assert!(!d.allowed);
    // 平台工具名（Windows `PowerShell`）同样命中 shell 特判。
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "git log --oneline"}),
        &meta("high"),
    );
    assert!(d.allowed);
    let d = e.evaluate(
        "Bash",
        &serde_json::json!({"command": "git push origin main"}),
        &meta("high"),
    );
    assert!(!d.allowed);
}

#[test]
#[serial]
fn readonly_shell_command_bypasses_manual_and_auto() {
    let (state, e) = engine(ApprovalTier::Manual);
    // 截图场景：变量赋值 + 调用 rg 检索 → manual 档直接放行。
    let cmd = serde_json::json!({"command": r#"$rg="c:\tools\rg.exe"; & $rg -n "pattern" src"#});
    let d = e.evaluate("PowerShell", &cmd, &meta("high"));
    assert!(d.allowed);
    assert!(!d.needs_user);
    // auto 档同样放行。
    state.set_tier(ApprovalTier::Auto);
    let d = e.evaluate("PowerShell", &cmd, &meta("high"));
    assert!(d.allowed);
    // 非只读命令维持各档位原审批策略（Auto 档经 AI 审核裁决，Manual 档弹卡）。
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "Remove-Item x"}),
        &meta("high"),
    );
    assert!(!d.allowed);
    assert!(d.needs_user);
    // 非 shell 工具不受影响（无 command 参数）：manual 档 write 仍需审批。
    state.set_tier(ApprovalTier::Manual);
    let d = e.evaluate(
        "WriteFile",
        &serde_json::json!({"command": "rg foo"}),
        &meta("write"),
    );
    assert!(d.needs_user);
}

#[test]
#[serial]
fn custom_mode_applies_rules_and_falls_back() {
    let (state, e) = engine(ApprovalTier::Custom);
    // 黑名单拒绝 / 白名单放行 / 风险覆盖。
    state.set_rules(SessionRuleSet {
        rules: vec![
            Rule {
                tool: "PowerShell".into(),
                pattern: Some(Pattern::Command("rm ".into())),
                behavior: RuleBehavior::Deny,
            },
            Rule::tool("safe_write", RuleBehavior::Allow),
        ],
        risk_overrides: [("write".to_string(), false)].into_iter().collect(),
    });
    // deny 规则（内容匹配）拒绝。
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "rm -rf /"}),
        &meta("high"),
    );
    assert!(!d.allowed);
    assert!(!d.needs_user);
    // 白名单放行。
    let d = e.evaluate("safe_write", &serde_json::json!({}), &meta("write"));
    assert!(d.allowed);
    assert!(!d.needs_user);
    // 风险覆盖：write 免审批。
    let d = e.evaluate("other_write", &serde_json::json!({}), &meta("write"));
    assert!(d.allowed);
    assert!(!d.needs_user);
    // 未命中回退 manual：high 需审批。
    let d = e.evaluate("WebFetch", &serde_json::json!({}), &meta("high"));
    assert!(!d.allowed);
    assert!(d.needs_user);
}

#[test]
#[serial]
fn session_grant_allow_list_bypasses_manual_and_auto() {
    let (state, e) = engine(ApprovalTier::Manual);
    // 「始终允许该工具」落盘规则：manual 档下 write 工具直接放行。
    state.set_rules(SessionRuleSet {
        rules: vec![Rule::tool("WriteFile", RuleBehavior::Allow)],
        risk_overrides: HashMap::new(),
    });
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(d.allowed);
    assert!(!d.needs_user);
    // 热切 auto 后白名单依然放行。
    state.set_tier(ApprovalTier::Auto);
    let d = e.evaluate("WriteFile", &serde_json::json!({}), &meta("write"));
    assert!(d.allowed);
}

#[test]
#[serial]
fn command_allow_rule_bypasses_manual() {
    let (state, e) = engine(ApprovalTier::Manual);
    // 「始终允许该命令」：命令前缀 allow 条目（AlwaysCommand 落地处）。
    state.set_rules(SessionRuleSet {
        rules: vec![Rule {
            tool: "PowerShell".into(),
            pattern: Some(Pattern::Command("git ".into())),
            behavior: RuleBehavior::Allow,
        }],
        risk_overrides: HashMap::new(),
    });
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "git status"}),
        &meta("high"),
    );
    assert!(d.allowed);
    assert!(!d.needs_user);
    // 非匹配命令仍需审批。
    let d = e.evaluate(
        "PowerShell",
        &serde_json::json!({"command": "npm install"}),
        &meta("high"),
    );
    assert!(!d.allowed);
    assert!(d.needs_user);
}

#[test]
#[serial]
fn deny_rules_take_priority_over_allow_rules_and_full_tier() {
    // Full 档下 deny 规则仍然拦截（安全兜底）。
    let (state, e) = engine(ApprovalTier::Full);
    state.set_rules(SessionRuleSet {
        rules: vec![Rule::tool("PowerShell", RuleBehavior::Deny)],
        risk_overrides: HashMap::new(),
    });
    let d = e.evaluate("PowerShell", &serde_json::json!({}), &meta("high"));
    assert!(!d.allowed);
    assert!(!d.needs_user);
    // deny 优先于 allow。
    state.set_tier(ApprovalTier::Manual);
    state.set_rules(SessionRuleSet {
        rules: vec![
            Rule::tool("PowerShell", RuleBehavior::Allow),
            Rule::tool("PowerShell", RuleBehavior::Deny),
        ],
        risk_overrides: HashMap::new(),
    });
    let d = e.evaluate("PowerShell", &serde_json::json!({}), &meta("high"));
    assert!(!d.allowed);
    assert!(!d.needs_user);
}

#[test]
#[serial]
fn plan_mode_ignores_session_grant_allow_rules() {
    let (state, e) = plan_engine();
    state.set_rules(SessionRuleSet {
        rules: vec![Rule::tool("WriteFile", RuleBehavior::Allow)],
        risk_overrides: HashMap::new(),
    });
    // plan 为硬只读约束：白名单不生效，写工具直接拒绝。
    let d = e.evaluate(
        "WriteFile",
        &serde_json::json!({"path": "src/main.rs"}),
        &meta("write"),
    );
    assert!(!d.allowed);
    assert!(!d.needs_user);
}

#[tokio::test]
#[serial]
async fn plan_gate_wired_via_registry_state_is_plan() {
    let registry = SessionModeRegistry::default();
    let state = registry.state_for("s1");
    let gate: Arc<dyn Fn() -> bool + Send + Sync> = {
        let state = Arc::clone(&state);
        Arc::new(move || state.is_plan())
    };
    assert!(!gate());
    registry.set_workflow("s1", WorkflowState::Plan);
    assert!(gate());
}

/// 记录 plan 文案的 mock 审批器。
struct RecordingPlanApprover {
    decision: PlanDecision,
}

#[async_trait::async_trait]
impl PlanApprover for RecordingPlanApprover {
    async fn approve(&self, _plan: &str) -> PlanDecision {
        self.decision.clone()
    }
}

#[tokio::test]
#[serial]
async fn auto_exit_plan_approver_falls_back_to_tier() {
    // 批准（默认 Interactive）→ 退出 plan 回落 manual 逐次审批。
    let state = Arc::new(SessionModeState::new(ApprovalTier::Custom));
    state.set_workflow(WorkflowState::Plan);
    let approver = AutoExitPlanApprover {
        inner: Arc::new(RecordingPlanApprover {
            decision: PlanDecision {
                verdict: PlanVerdict::Approve,
                mode: None,
                feedback: None,
            },
        }),
        state: Arc::clone(&state),
        on_exit: None,
    };
    let decision = approver.approve("# plan").await;
    assert_eq!(decision.verdict, PlanVerdict::Approve);
    assert_eq!(state.workflow(), WorkflowState::Normal);
    assert_eq!(state.tier(), ApprovalTier::Manual);

    // 批准并选择 Auto → 回落 auto 全权档。
    state.set_workflow(WorkflowState::Plan);
    let approver = AutoExitPlanApprover {
        inner: Arc::new(RecordingPlanApprover {
            decision: PlanDecision {
                verdict: PlanVerdict::Approve,
                mode: Some(PlanMode::Auto),
                feedback: None,
            },
        }),
        state: Arc::clone(&state),
        on_exit: None,
    };
    approver.approve("# plan").await;
    assert_eq!(state.workflow(), WorkflowState::Normal);
    assert_eq!(state.tier(), ApprovalTier::Auto);

    // 拒绝 → 保持 plan 状态与原档位（Agent 按反馈修订后重新 ProposePlan）。
    state.set_workflow(WorkflowState::Plan);
    let approver = AutoExitPlanApprover {
        inner: Arc::new(RecordingPlanApprover {
            decision: PlanDecision {
                verdict: PlanVerdict::KeepPlanning,
                mode: None,
                feedback: Some("改为只读".into()),
            },
        }),
        state: Arc::clone(&state),
        on_exit: None,
    };
    let decision = approver.approve("# plan").await;
    assert_eq!(decision.verdict, PlanVerdict::KeepPlanning);
    assert_eq!(state.workflow(), WorkflowState::Plan);
    assert_eq!(state.tier(), ApprovalTier::Auto);
}

#[test]
#[serial]
fn plan_mode_text_follows_live_workflow() {
    let (state, _e) = engine(ApprovalTier::Manual);
    // manual：无规划指令分节。
    assert!(plan_mode_text(&state).is_none());
    // 热切换 plan：立即生效（harness 每 run 重算）。
    state.set_workflow(WorkflowState::Plan);
    let text = plan_mode_text(&state).unwrap_or_default();
    assert!(text.contains("Plan mode is active"));
}

#[test]
#[serial]
fn plan_file_rel_derives_from_session_id() {
    let store = PermissionRuleStore::default();
    let state = SessionModeState::new_with_store(
        ApprovalTier::Manual,
        "ABCDEF12-3456-7890-abcd-ef1234567890",
        store,
    );
    assert_eq!(
        state.plan_file_rel().as_deref(),
        Some(".ava/plans/plan-abcdef12.md")
    );
    // 无会话 ID（测试/无会话装配）→ 无计划文件。
    assert_eq!(
        SessionModeState::new(ApprovalTier::Auto).plan_file_rel(),
        None
    );
}

#[test]
#[serial]
fn plan_mode_allows_only_plan_file_writes() {
    let state = Arc::new(SessionModeState::new_with_store(
        ApprovalTier::Auto,
        "abcdef12-rest-of-session-id",
        PermissionRuleStore::default(),
    ));
    state.set_workflow(WorkflowState::Plan);
    let e = SessionPermissionEngine { state };
    // 计划文件本身放行（含 `./` 前缀与大小写变体——Windows 大小写不敏感语义）。
    let d = e.evaluate(
        "WriteFile",
        &serde_json::json!({"path": ".ava/plans/plan-abcdef12.md"}),
        &meta("write"),
    );
    assert!(d.allowed);
    let d = e.evaluate(
        "EditFile",
        &serde_json::json!({"path": "./.ava/plans/PLAN-ABCDEF12.md"}),
        &meta("write"),
    );
    assert!(d.allowed);
    // 其余写路径拒绝。
    let d = e.evaluate(
        "WriteFile",
        &serde_json::json!({"path": "src/main.rs"}),
        &meta("write"),
    );
    assert!(!d.allowed);
    assert!(d.reason.contains("plan file"));
    // `..` 逃逸尝试失败关闭。
    let d = e.evaluate(
        "WriteFile",
        &serde_json::json!({"path": "../escape.md"}),
        &meta("write"),
    );
    assert!(!d.allowed);
}

#[test]
#[serial]
fn plan_mode_text_includes_plan_file_info() {
    let tmp = std::env::temp_dir().join(format!("ava_plan_file_{}", std::process::id()));
    let plan_dir = tmp.join(".ava").join("plans");
    std::fs::create_dir_all(&plan_dir).unwrap();
    let plan_path = plan_dir.join("plan-abcdef12.md");
    std::fs::write(&plan_path, "# My Plan\n- step").unwrap();

    let state = Arc::new(SessionModeState::new_with_store(
        ApprovalTier::Auto,
        "abcdef12-rest",
        PermissionRuleStore::new(tmp.clone()),
    ));
    state.set_workflow(WorkflowState::Plan);
    let text = plan_mode_text(&state).unwrap_or_default();
    assert!(text.contains("Plan File Info"));
    assert!(text.contains(".ava/plans/plan-abcdef12.md"));
    assert!(text.contains("exists: true"));
    // 文件已存在 → 重入续写提示（对齐 claude-code plan_mode_reentry）。
    assert!(text.contains("read it first and continue editing"));

    // 清理临时目录。
    let _ = std::fs::remove_file(&plan_path);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// 档位 → 沙箱模式联动：`Full` 档「完全放行」必须让执行层真正直通，
/// 其余档位维持静态基线；档位热切换立即生效。
#[test]
#[serial]
fn tier_exec_mode_source_maps_full_tier_to_direct_all() {
    let state = Arc::new(SessionModeState::new(ApprovalTier::Auto));
    let source = TierExecModeSource::new(Arc::clone(&state), SandboxExecMode::Auto);
    assert_eq!(source.effective_exec_mode(), SandboxExecMode::Auto);

    // 完全放行 → 直通执行（审批不弹窗且命令不被沙箱拦截）。
    state.set_tier(ApprovalTier::Full);
    assert_eq!(source.effective_exec_mode(), SandboxExecMode::DirectAll);

    // 回落 Auto → 恢复基线（按风险分流）。
    state.set_tier(ApprovalTier::Auto);
    assert_eq!(source.effective_exec_mode(), SandboxExecMode::Auto);

    // 基线为全量沙箱时，Full 档仍覆盖为直通（用户显式放行优先）。
    let state = Arc::new(SessionModeState::new(ApprovalTier::Manual));
    let source = TierExecModeSource::new(Arc::clone(&state), SandboxExecMode::SandboxAll);
    assert_eq!(source.effective_exec_mode(), SandboxExecMode::SandboxAll);
    state.set_tier(ApprovalTier::Full);
    assert_eq!(source.effective_exec_mode(), SandboxExecMode::DirectAll);
}
