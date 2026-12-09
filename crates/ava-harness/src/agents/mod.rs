//! `agents` — Agent 编排端口、定义与状态层（收敛自 ava-agents）。
//!
//! 本模块实现 Agent 编排的**端口与状态**，而**工具实现**（Task / Swarm /
//! Worker 等）迁移至 `ava-toolkit`（职责分离）：
//!
//! - `SubAgentHost`（host.rs）：子 Agent 宿主端口，抽象「如何运行一个嵌套 Agent 循环」。
//! - `AgentDefinition` / `AgentCatalog` / `builtin_agents`（definition.rs）：智能体定义层。
//! - `TaskRegistry` / `TaskHandle`（task_registry.rs）：后台任务生命周期状态。
//! - `AgentRegistry` / `AgentInstance`（registry.rs）：多智能体注册中心。
//! - `MessageBus` / `SendMessageTool` / `InboxTool`（bus.rs / message.rs）：智能体间消息。
//! - `TeammateTool` / `TeamStatusTool`（team.rs）：团队协作。
//!
//! 本模块不依赖业务层，通过 `SubAgentHost` 端口由业务层（ava-server）注入
//! 「如何运行子 Agent」，从而避免循环依赖（模块自足原则）。

pub mod bus;
pub mod context;
pub mod definition;
pub mod host;
pub mod message;
pub mod multi_agent;
pub mod registry;
pub mod task_registry;
pub mod team;

pub use bus::{id_token, InboxItem, InboxKind, MessageBus};
pub use context::SubAgentContext;
pub use definition::{
    builtin_agents, load_agents_from_dir, load_agents_from_json, parse_agent_markdown,
    parse_agents_json, read_only_tools, AgentCatalog, AgentDefinition, AgentSource,
};
pub use host::{
    extract_structured_output, SubAgentHost, SubAgentOptions, SubAgentPermission,
    SubAgentProgress, SubAgentProgressFn, SubAgentResult,
};
pub use message::{InboxTool, SendMessageTool};
pub use multi_agent::{MemberKind, MemberSpec, MultiAgentHost, TurnDisposition, TurnHandle};
pub use registry::{
    format_agent_id, parse_agent_id, sanitize_agent_name, AgentHandle, AgentInstance,
    AgentLimitError, AgentRegistry, AgentStatus, SpawnReservation,
};
pub use task_registry::{TaskHandle, TaskInfo, TaskRegistry, TaskStatus};
pub use team::{TeamStatusTool, TeammateTool};

use std::sync::Arc;

use crate::tool::AgentTool;

/// 聚合所有多智能体协作工具（绑定到宿主、智能体注册中心、消息总线与团队名）。
///
/// 返回：teammate / TeamStatus / send_message / inbox。
pub fn multi_agent_tools(
    host: Arc<dyn SubAgentHost>,
    agent_registry: Arc<AgentRegistry>,
    bus: Arc<MessageBus>,
    team_name: impl Into<String>,
    agent_id: impl Into<String>,
) -> Vec<Arc<dyn AgentTool>> {
    let team_name = team_name.into();
    let agent_id = agent_id.into();
    vec![
        Arc::new(TeammateTool::new(Arc::clone(&host), Arc::clone(&agent_registry), Arc::clone(&bus), team_name.clone())),
        Arc::new(TeamStatusTool::new(Arc::clone(&agent_registry), team_name)),
        Arc::new(SendMessageTool::new(Arc::clone(&bus), agent_id.clone())),
        Arc::new(InboxTool::new(bus, agent_id)),
    ]
}
