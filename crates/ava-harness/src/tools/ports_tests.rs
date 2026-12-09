//! `ports` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::Arc;

use super::*;

/// PlanMode 序列化形态稳定（审批卡回传字段核对）。
#[test]
fn plan_mode_as_str() {
    assert_eq!(PlanMode::Interactive.as_str(), "interactive");
    assert_eq!(PlanMode::Auto.as_str(), "auto");
}

/// PlanDecision 构造器语义（批准/批准并指定模式/拒绝/无响应）。
#[test]
fn plan_decision_constructors() {
    assert_eq!(
        PlanDecision::approved(),
        PlanDecision { verdict: PlanVerdict::Approve, mode: None, feedback: None }
    );
    assert_eq!(
        PlanDecision::approved_with(PlanMode::Auto),
        PlanDecision { verdict: PlanVerdict::Approve, mode: Some(PlanMode::Auto), feedback: None }
    );
    assert_eq!(
        PlanDecision::rejected(Some("改一下".into())),
        PlanDecision { verdict: PlanVerdict::KeepPlanning, mode: None, feedback: Some("改一下".into()) }
    );
    assert_eq!(
        PlanDecision::dismissed(),
        PlanDecision { verdict: PlanVerdict::Dismissed, mode: None, feedback: None }
    );
}

/// SessionObserver 为对象安全的端口 trait（宿主以 `Arc<dyn SessionObserver>` 注入）。
#[test]
fn session_observer_is_object_safe() {
    fn assert_obj_safe(_: Arc<dyn SessionObserver>) {}
    struct Nop;
    impl SessionObserver for Nop {
        fn on_user_message(&self, _: &str, _: u64, _: &str) {}
        fn on_assistant_message(&self, _: &str, _: u64, _: &str) {}
        fn on_tool_start(&self, _: &str, _: u64, _: &str, _: &Value) {}
        fn on_tool_result(&self, _: &str, _: u64, _: &str, _: &str, _: ToolOutcomeKind) {}
        fn on_turn_end(&self, _: &str, _: u64) {}
    }
    assert_obj_safe(Arc::new(Nop));
}
