//! 进度事件与端口定义。
//!
//! 引擎与宿主的全部交互收敛于 [`WorkflowPorts`]：[`AgentRunner`]（子智能体执行）、
//! [`EventSink`]（进度事件分发）、[`JournalStore`]（journal 持久化）。集成层（ava-server）
//! 负责实现并装配，引擎不感知任何宿主类型。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::event::WorkflowEvent;
use crate::journal::JournalStore;
use crate::model::{AgentRunParams, AgentRunResult};

/// dyn 兼容的 future 别名（对齐 ava-agents `SubAgentHost` 先例；显式 Future 契约，不引 async-trait）。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 子智能体实时进度（由宿主在执行期间多次回调）。
#[derive(Debug, Clone, Default)]
pub struct AgentProgress {
    pub token_count: u64,
    pub tool_count: u32,
    pub last_tool: Option<String>,
}

/// 实时进度回调。
pub type ProgressFn = Arc<dyn Fn(AgentProgress) + Send + Sync>;

/// 单次 agent 调用的执行上下文。
#[derive(Clone)]
pub struct AgentRunCtx {
    pub run_id: String,
    /// 当前 run 内的调用序号。
    pub seq: u64,
    /// 取消令牌（run 级 token 的派生；宿主应将其传导到子智能体取消）。
    pub token: CancellationToken,
    /// 实时进度回调（None 表示不收集）。
    pub on_progress: Option<ProgressFn>,
}

/// 子智能体执行端口：由集成层实现（ava-server 内把 `SubAgentHost` 适配为本端口）。
pub trait AgentRunner: Send + Sync {
    /// 运行一个 agent 调用，返回结果三态。取消时应尽快返回（结果会被丢弃）。
    fn run_agent<'a>(
        &'a self,
        params: &'a AgentRunParams,
        ctx: AgentRunCtx,
    ) -> BoxFuture<'a, AgentRunResult>;
}

/// 进度事件分发端口（集成层接到 WS 广播 / 遥测 / 状态归约）。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: WorkflowEvent);
}

/// 端口集合。
#[derive(Clone)]
pub struct WorkflowPorts {
    pub agent_runner: Arc<dyn AgentRunner>,
    pub events: Arc<dyn EventSink>,
    pub journal: Arc<dyn JournalStore>,
}
