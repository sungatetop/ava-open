//! 子智能体宿主（M9，设计文档 `docs/ava-server/modules/subagent/ava-m9-subagent-design.md`）。
//!
//! server 侧 [`SubAgentHost`] 实现：子 run = 「assembly 子装配 + 一次
//! `run_agent_loop`」。M9a 提供宿主本体与装配/门禁组件；M9b 由编排工具
//! 装配接入主会话并映射前端事件契约。

mod assemble;
mod gate;
mod host;
mod limits;
mod pricing;
mod wire;

pub use assemble::{subagent_system_prompt, SubagentToolSource};
pub use gate::{chain, plan_gate_hook, PlanGateProbe};
pub use host::{ParentApproval, SubAgentHostImpl};
pub use limits::{
    approval_timeout_from_env, team_tools_enabled_from_env, SubAgentLimits,
    MAX_CONCURRENT_SUBAGENTS, MAX_SPAWN_DEPTH,
};
pub use wire::{build_session_host, SubagentWiring};
