//! 工作流集成层（ava-server 侧）：ava-workflow 引擎 + 子智能体宿主适配 + run 管理。
//!
//! 与 orchestration（OrchestraGraph）完全独立（设计文档 §2）：独立执行载体
//! （`SubAgentHost` sidechain）、独立存储（`<project-dir>/workflow/`）、独立事件通道
//! （`/ws/workflow/{runId}` + `WorkflowEvent`），无共享代码与互转。
//!
//! 分层：
//! - `adapter`：`SubAgentHost → AgentRunner` 端口适配（字段一一映射 + 进度桥接）。
//! - `state`：运行态视图（RunState）+ 事件归约（reducer，引擎不持运行态）。
//! - `store`：run 落盘（程序快照 / 终态 `state.json` / GC）。
//! - `service`：业务门面（launch / kill / resume / 查询 / 命名工作流扫描）。
//! - `tool`：会话内工作流工具（WorkflowSave 创建/更新 + WorkflowRun 启动，主智能体
//!   经二者完成"创建 → 执行"闭环）。

pub mod adapter;
pub mod service;
pub mod state;
pub mod store;
pub mod tool;

pub use adapter::HostAgentRunner;
pub use service::{NamedWorkflow, WorkflowService, WorkflowWsMessage};
pub use state::{AgentStateView, RunState, RunStateStatus};
pub use store::RunStore;
pub use tool::{WorkflowRunTool, WorkflowSaveTool};
