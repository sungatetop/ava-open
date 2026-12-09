//! 会话级常驻授权。

use std::collections::BTreeSet;

/// 会话级常驻授权：AlwaysTool / AlwaysCommand 在会话内持久化。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SessionGrants {
    pub tools: BTreeSet<String>,
    pub commands: BTreeSet<String>,
}

impl SessionGrants {
    pub fn new() -> Self {
        Self::default()
    }

    /// 添加一个始终允许的工具。
    pub fn allow_tool(&mut self, tool: impl Into<String>) {
        self.tools.insert(tool.into());
    }

    /// 添加一个始终允许的命令。
    pub fn allow_command(&mut self, command: impl Into<String>) {
        self.commands.insert(command.into());
    }

    pub fn is_tool_allowed(&self, tool: &str) -> bool {
        self.tools.contains(tool)
    }

    pub fn is_command_allowed(&self, command: &str) -> bool {
        self.commands.contains(command)
    }

    /// 清除指定工具授权；返回是否实际移除。
    pub fn clear_tool(&mut self, tool: &str) -> bool {
        self.tools.remove(tool)
    }

    /// 清除指定命令授权。
    pub fn clear_command(&mut self, command: &str) -> bool {
        self.commands.remove(command)
    }

    /// 全部清除。
    pub fn clear_all(&mut self) {
        self.tools.clear();
        self.commands.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty() && self.commands.is_empty()
    }
}

#[cfg(test)]
#[path = "grants_tests.rs"]
mod tests;
