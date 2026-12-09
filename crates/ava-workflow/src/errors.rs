//! workflow 引擎错误类型。
//!
//! `run_program` 以 [`crate::RunOutcome`] 收口（Killed/Failed 映射在 outcome 内），
//! 本枚举用于执行过程中的结构化错误传递：程序校验、模板求值、预算超支、取消与 journal IO。

/// 引擎错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkflowError {
    /// run 被取消（kill）。执行器将其映射为 `RunStatus::Killed`。
    #[error("workflow run aborted")]
    Aborted,
    /// 输出 token 预算超支。
    #[error("budget exceeded: spent {spent} of {total} output tokens")]
    BudgetExceeded { spent: u64, total: u64 },
    /// agent 调用最终失败（重试后仍 Dead）且不在可降级上下文内（如顶层 Agent 步骤）。
    #[error("agent step `{step}` failed: {reason}")]
    AgentFailed {
        step: String,
        reason: crate::model::DeadReason,
    },
    /// 模板求值失败（路径缺失或导航到标量内部）。
    #[error("template render failed for step `{step}`: {message}")]
    Template { step: String, message: String },
    /// 程序非法（反序列化后的语义校验，如步骤 id 重复）。
    #[error("invalid workflow program: {0}")]
    InvalidProgram(String),
    /// journal 读写失败。
    #[error("journal error: {0}")]
    Journal(String),
}
