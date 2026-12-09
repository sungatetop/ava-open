//! loop 自身错误。
//!
//! 主路径错误**不进这里**：模型/传输失败按错误进流契约编码为 assistant 收尾
//! 消息；工具失败转为 `is_error = true` 的 toolResult。本类型仅承载 loop 无法
//! 自愈的前置条件违约。

use thiserror::Error;

#[derive(Debug, Error)]
pub enum LoopError {
    /// `run_agent_loop_continue` 的前置条件不满足：上下文为空，或末条消息已是
    /// assistant（provider 会拒绝该请求形态）。
    #[error("cannot continue: {0}")]
    InvalidContinue(&'static str),
}
