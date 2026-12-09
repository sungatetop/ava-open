//! 本轮改动文件（deliverables 第一期，借鉴 dsh `workspace-changes`）：
//! 每轮 run 用 git 工作树快照对比 + 文件工具执行前捕获，记录本轮改动的
//! 文件及增删行数。摘要主存 Host 内存（[`store::ChangesStore`]，随容量淘汰），
//! 并镜像落盘 sidecar（[`persist`]，Phase 4）——server 重启后经读端点懒加载
//! 回灌，历史轮次的产物卡片仍可读；宣告事件 `workspace_changes` 仅广播，
//! diff 按需经 HTTP 读取。

pub mod persist;
pub mod recorder;
pub mod snapshot;
pub mod store;

pub(crate) use recorder::TurnChangesRecorder;
pub use store::{ChangesLimits, ChangesStore, WorkspaceChangesSummary};
