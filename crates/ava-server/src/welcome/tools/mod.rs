//! WelcomeAgent 工具面：查询上下文 + 校验并落盘。
//!
//! 精确两件（`welcome_query` / `welcome_generate`）：模型只通过工具读上下文、
//! 只通过工具写缓存，service 不再解析自由文本、也不再事后校验。

mod generate;
mod query;

pub use generate::WelcomeGenerateTool;
pub use query::WelcomeQueryTool;

use ava_harness::tool::AgentToolResult;
use ava_providers::types::ContentBlock;

/// 文本结果归一：`content` = 渲染文本（模型面），`details` = 结构化 value（UI/日志面）。
pub(super) fn text_result(text: String, details: serde_json::Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text }],
        details,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}
