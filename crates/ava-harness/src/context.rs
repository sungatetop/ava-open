//! Agent 上下文快照：`{ system_prompt, messages, tools }`。
//!
//! 工具集挂在 context 上：`prepare_next_turn` 通过更换上下文间接换
//! 工具；单次 run 内工具查找一律走 context。

use std::sync::Arc;

use ava_providers::ToolDefinition;

use crate::message::AgentMessage;
use crate::tool::AgentTool;

/// 上下文快照。`Clone` 为浅拷贝（消息与工具均为堆数据克隆，成本可接受）。
#[derive(Clone, Default)]
pub struct AgentContext {
    pub system_prompt: Option<String>,
    pub messages: Vec<AgentMessage>,
    pub tools: Vec<Arc<dyn AgentTool>>,
}

impl AgentContext {
    /// 空上下文。
    pub fn new() -> Self {
        Self::default()
    }

    /// 全部工具定义（下发 LLM 的 tools 参数）。
    pub fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools.iter().map(|t| t.definition()).collect()
    }

    /// 按名称查找工具。
    pub fn find_tool(&self, name: &str) -> Option<Arc<dyn AgentTool>> {
        self.tools.iter().find(|t| t.definition().name == name).cloned()
    }
}

impl std::fmt::Debug for AgentContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tool_names: Vec<String> = self.tools.iter().map(|t| t.definition().name).collect();
        f.debug_struct("AgentContext")
            .field("system_prompt", &self.system_prompt)
            .field("messages", &self.messages.len())
            .field("tools", &tool_names)
            .finish()
    }
}
