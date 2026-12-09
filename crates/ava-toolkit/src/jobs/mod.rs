//! jobs 运行时：后台命令任务的一等公民化（对齐 dsh jobs 设计）。
//!
//! 职责边界（根治 BackgroundManager 补丁栈的三处错位）：
//! - **所有权内建于 spawn**：[`JobSpec::owner`] 在启动时绑定会话，
//!   消灭「task_id → session_id」事后映射；
//! - **settle 是一等事件**：[`JobRegistry::settle`] first-wins，经
//!   [`watch`] 广播恰好一次，waiter 计数支撑通知防重（`awaited`）；
//! - **输出由运行时托管**：有界 [`ring::OutputRing`] + registry 持有
//!   消费游标（[`JobRegistry::read`]），观察者偏移读（[`JobRegistry::read_at`])
//!   与消费读互不干扰。
//!
//! 进程的 spawn / kill 属执行后端（`background` 瘦身后保留的部分）；
//! registry 不持有进程句柄，终止经由启动时注入的 [`types::JobCancel`] 钩子
//! 转发，由生产者负责最终 settle（契约：cancel 必然导致 settle）。

pub mod registry;
pub mod ring;
pub mod spill;
pub mod types;

pub use registry::{
    JobError, JobRegistry, KillResult, SettledEvent, DEFAULT_LIVE_RETENTION,
    DEFAULT_MAX_JOBS_PER_OWNER, SETTLED_RETENTION,
};
pub use ring::{Channel, Chunk, OutputRing, RingRead};
pub use spill::SpillStore;
pub use types::{
    JobCancel, JobId, JobKind, JobOutcome, JobSpec, JobStatus, JobView, KillOrigin, SessionId,
};
