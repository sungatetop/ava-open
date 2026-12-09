//! ava-workflow — 脚本式确定性工作流引擎。
//!
//! 引擎接收一份确定性执行程序（[`WorkflowProgram`]，JSON 可序列化），经端口派发子智能体调用、
//! 按 seq 记录 journal、支持断点重放。引擎零编排感知：不依赖 ava-agents /
//! ava-transcript / ava-server，全部宿主能力经 [`WorkflowPorts`] 注入。
//!
//! - 断点重放：agent 调用 key = `sha256(展开后 prompt + 规范化参数)`，journal 命中即重放，
//!   程序/参数变更（key 失配）则截断后续 journal 全量重跑；
//! - 确定性：程序静态、模板求值纯函数、分支/循环条件仅依赖已注册输出；
//! - 并发：`tokio::sync::Semaphore` 限流（默认 3，上限 16），输出 token 预算可选。
//!
//! 设计文档：`ava/docs/ava-server/modules/workflow/ava-workflow-engine-design.md`。

mod errors;
mod event;
mod journal;
mod model;
mod ports;
mod runner;
mod template;

pub use errors::WorkflowError;
pub use event::WorkflowEvent;
pub use journal::{agent_call_key, FileJournalStore, InMemoryJournalStore, JournalEntry, JournalStore};
pub use model::{
    AgentRunParams, AgentRunResult, AgentStep, DeadReason, PhaseDecl, RunStatus, Step, UntilCond,
    WorkflowProgram,
};
pub use ports::{
    AgentProgress, AgentRunner, AgentRunCtx, BoxFuture, EventSink, ProgressFn, WorkflowPorts,
};
pub use runner::{run_program, RunOptions, RunOutcome};
pub use template::render;
