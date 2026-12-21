//! ava-server 边车 crate 根。
//!
//! 架构：独立 Server Sidecar，HTTP(REST) + WebSocket 服务
//! ava-app 薄壳。本 crate 承载引擎与原生能力，并按完善计划分层组织各阶段模块。
//!
//! 阶段划分：
//! - 阶段 A（安全）：`security`
//! - 阶段 B（Provider）：`providers`
//! - 阶段 C（兼容 + 审批）：`chat_completions`、`approval`
//! - 阶段 D（存储 + 记忆 + 信任 + 命名）：`secrets`、`memory`、`trust`、`autotitle`

pub mod a2a;
pub mod a2a_auth;
pub mod acp;
pub mod agent_team;
pub mod agents;
pub mod app_settings;
pub mod approval;
pub mod assembly;
pub mod auth;
pub mod bridges;
pub mod browser_cmd;
pub mod browser_control;
pub mod browser_control_tools;
pub mod browser_install;
pub mod browser_router;
pub mod builtin_browser_tools;
pub mod butler;
pub mod channel_partition;
pub mod channels;
pub mod delivery;
pub mod enterprise_auth;
pub mod web_search_tool;

pub mod channel_tools;
pub mod chat_completions;
pub mod comfy_service;
pub mod comfy_tools;
pub mod computer_use;
pub mod creative;
pub mod creative_tools;
pub mod cua_consent;
pub mod cua_preview;
pub mod db;
pub mod git;
pub mod goal_tool;
pub mod group_chat;
pub mod group_store;
pub mod group_tools;
pub mod group_workspace;
pub mod instance_id;
pub mod instructions;
pub mod mcp;
pub mod mcp_tools;
pub mod memory;
pub mod memory_pipeline;
pub mod middleware;
pub mod notifications;
pub mod orchestration;
pub mod plugins;
pub mod providers;
pub mod publish;
pub mod quick_commands;
pub mod runtimes;
pub mod seat;
pub mod secrets;
pub mod security;
pub mod session_projection;
pub mod session_query;
pub mod session_run;
pub mod sessions;
pub mod shell_readonly;
pub mod skill_learning;
pub mod skill_search;
pub mod skillhub;
pub mod skills;
pub mod square_agent_tools;
pub mod square_bus;
pub mod square_gateway_client;
pub mod square_models;
pub mod square_skill_client;
pub mod steering;
pub mod stt;
pub mod subagent;
pub mod task_tools;
pub mod tasks;
pub mod terminal;
pub mod trust;
pub mod tts_service;
pub mod tts_tools;
pub mod user_migration;
pub mod utils;
pub mod welcome;
pub mod window_contract;
pub mod workflow;
pub mod workspaces;
pub mod ws;

pub use agent_team::{
    AgentTeamService, AgentTeamStore, ConsensusState, CoordMode, MemberPhase, MemberRole,
    ReviewStatus, TeamConsensus, TeamDef, TeamMember, TeamMode, TeamState, TeamStatus, TeamSummary,
    TeamTask, TeamTaskStatus, TeamTasks,
};
pub use agents::{compile_system_prompt, AgentDef, AgentInput, AgentManager, AgentSource};
pub use app_settings::AppSettings;
pub use approval::SessionGrants;
pub use auth::{AuthError, AuthService, ProfilePatch, User, UserPublic, UserRole, UserStatus};
pub use computer_use::ComputerUseSettings;
pub use enterprise_auth::{EnterpriseClient, EnterpriseError};
pub use instructions::{InstructionFile, InstructionsLoader, INSTRUCTIONS_SECTION};
pub use memory::{MemoryError as ServerMemoryError, MemoryService};
pub use orchestration::{
    Edge, GraphPhase, GraphProgress, Node, NodeKind, NodeMetadata, NodeStatus, NodeType,
    OrchestrationEvent, OrchestrationGraph, OrchestrationService, OrchestrationSession,
    OrchestrationStore, Port, PortDataType, PortPriority, Position, SessionStatus, SessionSummary,
    UsageStats,
};
pub use providers::{verify_openai_key, ProviderConfig, ProviderRouter, VerifyResult};
pub use quick_commands::{QuickCommand, QuickCommandInput, QuickCommandManager};
pub use secrets::{SecretStore, SecretsError};
pub use security::{
    origin_allowed, validate_message_payload, ByteCounter, RateLimiter, MAX_ATTACHMENTS_BYTES,
    MAX_MESSAGE_TEXT_CHARS, WS_MAX_FRAME_BYTES, WS_RATE_LIMIT_COUNT, WS_RATE_LIMIT_WINDOW_SECONDS,
};
pub use sessions::autotitle::title_from;
pub use sessions::{MessageDto, SessionInfo, SessionService};
pub use skill_learning::{SkillLearningObserver, SkillLearningSettings};
pub use tasks::{ScheduledTask, Scheduler, TaskManager, TaskStatus};
pub use trust::{TrustStatus, WorkspaceTrustStore};
pub use workspaces::{WorkspaceInfo, WorkspaceService};
