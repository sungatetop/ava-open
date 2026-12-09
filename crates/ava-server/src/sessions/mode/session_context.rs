//! [`SessionContext`] 端口实现：引擎 `ProposePlan` 分支读取 plan 门禁与计划文件。

use ava_harness::tools::ports::SessionContext;

use super::state::SessionModeState;
use super::types::WorkflowState;

/// 模式状态即会话上下文：引擎 `ProposePlan` 分支经 [`SessionContext`] 端口
/// 读取 plan 门禁与计划文件内容（对齐 codex `ToolInvocation.turn.mode` /
/// claude-code `ToolUseContext.getAppState()` 由工具自查），引擎零 plan 专属字段。
impl SessionContext for SessionModeState {
    fn is_plan_mode(&self) -> bool {
        self.is_plan()
    }

    fn plan_file_content(&self) -> Option<String> {
        self.plan_file_abs()
            .and_then(|p| std::fs::read_to_string(p).ok())
    }

    fn plan_file_path(&self) -> Option<String> {
        self.plan_file_rel()
    }

    fn enter_plan_mode(&self) {
        self.set_workflow(WorkflowState::Plan);
    }
}
