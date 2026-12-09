//! `task_auto_approver` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::tools::ports::PlanVerdict;

#[tokio::test]
async fn task_auto_plan_approver_approves_with_auto() {
    let approver = TaskAutoPlanApprover;
    let decision = approver.approve("plan text").await;
    assert_eq!(decision.verdict, PlanVerdict::Approve);
    assert_eq!(decision.mode, Some(PlanMode::Auto));
}
