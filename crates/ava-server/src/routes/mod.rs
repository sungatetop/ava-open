//! HTTP 端点 handler 按领域拆分（从 `main.rs` 抽出）。
//!
//! 本模块是**二进制侧**（`main.rs`）的子模块，通过 `crate::{AppState, SharedState}`
//! 访问二进制入口定义的共享状态类型。各子模块实现对应领域的 axum handler，
//! `main.rs` 的 `build_router` 通过 `crate::routes::*` 引用完成路由装配。

pub mod a2a;
pub mod agent_avatars;
pub mod agent_teams;
pub mod approval;
pub mod auth;
pub mod butler;
pub mod changes;
pub mod channels;
pub mod comfy;
pub mod computer_use;
pub mod creative;
pub mod enterprise_auth;
pub mod files;
pub mod files_open;
pub mod files_search;
pub mod goal;
pub mod groups;
pub mod mcp;
pub mod memory;
pub mod model_records;
pub mod models;
pub mod notifications;
pub mod orchestration;
pub mod providers;
pub mod quick_commands;
pub mod secrets;
pub mod sessions;
pub mod settings;
pub mod skill_learning;
pub mod skillhub;
pub mod skills;
pub mod square_credits;
pub mod square_gw;
pub mod stt;
pub mod tasks;
pub mod tts;
pub mod uploads;
pub mod welcome;
pub mod workflow;
pub mod worktrees;

pub use a2a::*;
pub use agent_teams::*;
pub use approval::*;
pub use auth::*;
pub use butler::*;
pub use channels::*;
pub use comfy::*;
pub use computer_use::*;
pub use creative::*;
pub use enterprise_auth::*;
pub use goal::*;
pub use groups::*;
pub use mcp::*;
pub use memory::*;
pub use model_records::*;
pub use models::*;
pub use notifications::*;
pub use orchestration::*;
pub use providers::*;
pub use quick_commands::*;
pub use secrets::*;
pub use sessions::*;
pub use settings::*;
pub use skill_learning::*;
pub use skillhub::*;
pub use skills::*;
pub use stt::*;
pub use tasks::*;
pub use tts::*;
pub use welcome::*;
pub use workflow::*;
