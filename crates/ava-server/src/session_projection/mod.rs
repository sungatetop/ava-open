//! 会话投影驱动层（投影契约 Phase 1 基础设施）。
//!
//! 对齐 dsh session-projection 三方拆分的「框架独占驱动」侧：订阅
//! `Session::append` 观察者回调，逐事件折叠派生视图并维护水位
//! （`as_of_seq`），以 `PartialEq` 比较抑制无变化发布（Phase 3 ws
//! 消费）。消费方只读视图快照，不接触事件流。
//!
//! - [`SessionProjectionDriver`]：单会话驱动器（水合重放 + append 折叠 +
//!   水位）；与 transcript 实例同生命周期（挂在 `SessionRunHandle` 上）；
//! - [`units::context_usage::ContextUsageProjection`]：result item 的
//!   whole-value usage 三元组折叠；
//! - [`units::turn_stats::TurnStatsProjection`]：result item 的轮次与
//!   锚点口径 token 累积折叠（goal 资源闸门的读数来源）；
//! - [`cache`]：投影快照落盘缓存（Phase 4，离线 baseline 跳过全量重放）。

pub mod cache;
pub mod driver;
pub mod units;

pub use driver::SessionProjectionDriver;
pub use units::context_usage::ContextUsageProjection;
pub use units::turn_stats::TurnStatsProjection;
