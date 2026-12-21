//! 智能体团队模块（面向用户的多智能体仿真）。
//!
//! 用户自由组建团队（选择/生成成员、配置协作模式），由团队调度器驱动多个对等的
//! 主智能体围绕主题协作，最终产出共识结论。与主会话的 swarm 工具（主智能体委派
//! 子智能体）互不隶属。
//!
//! 当前进度（阶段 A）：存储层 + 数据模型。
//! - `model`：团队定义/状态/任务/共识/成员等数据模型。
//! - `store`：团队元数据（JSON）+ 消息流（JSONL）落盘与路径解析（按用户分区派生）。
//! - `migrate`：旧项目目录团队数据并入 `<data>/teams/`，再按用户分区收编
//!   （启动期幂等迁移，见 ADR-008）。

mod board_cache;
pub mod consensus;
pub mod feed;
pub mod formation;
pub mod migrate;
pub mod model;
mod projection;
pub mod scheduler;
pub mod service;
pub mod store;
pub mod team_session;
pub mod tools;

pub use feed::{ButlerFeed, FeedSink};

pub use formation::{GeneratedMember, DEFAULT_COUNT, MAX_COUNT};
pub use model::{
    ConsensusState, CoordMode, MemberPhase, MemberRole, ReviewStatus, TeamConsensus, TeamDef,
    TeamIndex, TeamMember, TeamMode, TeamState, TeamStatus, TeamSummary, TeamTask, TeamTaskStatus,
    TeamTasks,
};
pub use scheduler::TeamRuntime;
pub use service::AgentTeamService;
pub use store::AgentTeamStore;
pub use team_session::{TeamSession, TeamSessionEntry};
