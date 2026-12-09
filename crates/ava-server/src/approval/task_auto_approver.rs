//! 无人值守会话的 plan 提议自动批准器：task / 团队成员等无人值守会话的
//! `ProposePlan` 直接批准并采用 Auto 执行模式，避免 `WsPlanApprover` 的
//! 600s 超时把回合反复拖住（无人回填审批）。普通工具审批的无人值守放行
//! 已由权限两轴收敛：会话装配即固定 Full 审批档（`handle_assembly` R4），
//! 不再需要平行的 Approver 特例类。

use async_trait::async_trait;

use ava_harness::tools::ports::{PlanApprover, PlanDecision, PlanMode};

/// 无人值守会话的 plan 提议自动批准器：`ProposePlan` 直接批准并采用
/// Auto 执行模式——agent 可自行完成「进入 plan → 规划 → 提交 → 退出」闭环
/// （`AutoExitPlanApprover` 装饰器随批准迁移权限状态）。
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskAutoPlanApprover;

#[async_trait]
impl PlanApprover for TaskAutoPlanApprover {
    async fn approve(&self, _plan: &str) -> PlanDecision {
        PlanDecision::approved_with(PlanMode::Auto)
    }
}

#[cfg(test)]
#[path = "task_auto_approver_tests.rs"]
mod tests;
