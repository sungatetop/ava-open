//! 子智能体上下文 — 隔离/共享策略。
//!
//! 默认**全隔离**：子智能体拥有独立消息历史、独立 agent_id、独立取消信号。
//! 通过 `SubAgentOptions` 显式 opt-in 共享（workspace / registry / abort / mailbox）。

use crate::agents::bus::MessageBus;
use crate::agents::registry::AgentRegistry;

/// 子智能体上下文 — 描述父级与共享资源，供 `SubAgentHost` 实现构建子引擎。
#[derive(Clone)]
pub struct SubAgentContext {
    /// 父智能体 id。
    pub parent_id: Option<String>,
    /// 父智能体类型。
    pub parent_type: Option<String>,
    /// 本次子智能体分配的 id。
    pub agent_id: String,
    /// 共享的注册中心。
    pub registry: Option<AgentRegistry>,
    /// 共享的消息总线。
    pub bus: Option<MessageBus>,
}

impl SubAgentContext {
    /// 构建一个隔离上下文（除显式共享项外全隔离）。
    pub fn new(
        agent_id: String,
        parent_id: Option<String>,
        parent_type: Option<String>,
        registry: Option<AgentRegistry>,
        bus: Option<MessageBus>,
    ) -> Self {
        Self { parent_id, parent_type, agent_id, registry, bus }
    }
}