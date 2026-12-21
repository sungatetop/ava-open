//! 总管家（Super-Agent / butler，设计 `docs/design/ava-super-agent-butler-design.md`）。
//!
//! 定位：一个跨工作空间的常驻 root 会话（`session_type = "butler"`），复用
//! `SessionResident` 常驻 driver；靠 scoped 工具派发与监督 worker（普通会话），
//! 靠统一事件源投递唤醒，靠通知分级与注意力预算面向用户。
//!
//! M1-① 装配与恢复（[`ButlerHost`]）；M1-② worker 台账（[`roster`]：三段式
//! 派发登记 + revision CAS 读改写 + 重启对账）；M1-③ 派发工具面（[`tools`]：
//! 五件 scoped 工具，仅 butler 会话装配）；M1-④ 事件回灌（[`events`]：
//! SessionEventSource settle 回灌）与 L2 通知聚合（[`notification`]：§5.5
//! 注意力预算的 M1 子集）。

/// butler 数据根目录名（`<AVA_HOME>/butler/`）：roster 台账落此；与创建分支
/// 的跨工作空间虚拟工作空间根（`sessions::create_impl`）共用同一常量。
pub(crate) const BUTLER_DIR: &str = "butler";

pub mod activation;
pub mod approval_proxy;
pub mod attention;
pub mod conversation;
pub mod file_watch;
pub(crate) mod guard;
pub mod heartbeat;
pub mod im_inbound;
pub(crate) mod letter;
pub(crate) mod memory_brief;
pub(crate) mod prompt;
pub(crate) mod team_feed;

mod host;
pub(crate) mod roster;
pub(crate) mod tools;
mod workspace_switch;

pub mod events;
pub mod notices;
pub mod notification;

pub use host::ButlerHost;
pub use host::BUTLER_SESSION_TYPE;
pub use notification::Notifier;
pub use roster::{
    ApprovalPolicy, EscalationEntry, ReconcileReport, RosterFile, RosterStore, RosterWorker,
    WorkerStatus,
};
pub use tools::ButlerDeps;
pub use workspace_switch::{deliver_switch, ACTIVE_WORKSPACE_FILE};
