//! 原生 [`AgentTool`](ava_harness::tool::AgentTool) 实现的共享辅助
//! （设计 §5.8）。T1 起逐批原生化时复用，非公共 API。

use ava_harness::tool::{AgentToolResult, ToolFailure};
use ava_providers::ContentBlock;
use serde_json::Value;

/// 从工具参数取字符串字段；缺失即 [`ToolFailure`]。
pub(crate) fn arg_str<'a>(arguments: &'a Value, key: &str, tool: &str) -> Result<&'a str, ToolFailure> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolFailure::message(format!("{tool}: missing {key}")))
}

/// 执行结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
pub(crate) fn finalize(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text: value.to_string() }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}
