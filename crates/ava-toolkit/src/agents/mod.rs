//! Agent 工具实现层（从 `ava-agents` 迁移至此，保持「工具实现」与「编排端口」分离）。
//!
//! 本模块承载**子 Agent 编排工具**（SpawnAgent / worker / TaskStatus）与
//! **广场专家工具**（ListExpertAgents / SearchExpertAgents / CreateExpertAgent / DelegateToExpert）。
//!
//! 依赖 `ava-agents` 的端口与状态层（`SubAgentHost` / `TaskRegistry` / `AgentCatalog`），
//! 运行子 Agent 循环、管理后台任务生命周期；广场专家数据经 `ExpertAgentStore` 端口注入，
//! 由业务层（ava-server `AgentManager`）实现，保持本 crate 不依赖 DB。

pub mod delegate_task_tool;
pub mod expert;
pub mod worker_tool;

pub use delegate_task_tool::DelegateTaskTool;
pub use expert::{
    compile_expert_prompt, ExpertAgentStore, ExpertDef, ExpertInput, ExpertSource, ExpertTools,
};
pub use worker_tool::{TaskStatusTool, WorkerNotify, WorkerTool};

use std::sync::Arc;

use ava_harness::agents::{AgentCatalog, AgentRegistry, SubAgentHost, TaskRegistry};
use ava_harness::tool::AgentTool;

/// 聚合所有子 Agent 编排工具（绑定到子 Agent 宿主、任务注册表与智能体注册中心）。
///
/// 返回：SpawnAgent（单次单 Agent 委派）/ worker / TaskStatus。
/// `agent_registry` 注入后 `SpawnAgent` 受配额/深度约束并可中止。
/// `parent_agent_id` 为当前会话根智能体 id，作为 spawn 树根。
/// SpawnAgent 不注入目录快照（`subagentType` 描述为通用提示形态）。
pub fn agent_tools(
    host: Arc<dyn SubAgentHost>,
    registry: Arc<TaskRegistry>,
    agent_registry: Arc<AgentRegistry>,
    parent_agent_id: impl Into<String>,
) -> Vec<Arc<dyn AgentTool>> {
    agent_tools_with_notify(host, registry, agent_registry, parent_agent_id, None, None)
}

/// [`agent_tools`] 的带 worker 完成通知与目录快照形态：`on_worker_complete` 在后台
/// worker 任务完成/失败时触发一次（M9c server 装配转 follow-up `<task-notification>`；
/// 其余调用方传 `None`）；`catalog` 注入后 SpawnAgent 的 `subagentType` 描述动态生成
/// `name: when_to_use` 清单（内置 + `.ava/agents/*.md` 自定义 agent）。
pub fn agent_tools_with_notify(
    host: Arc<dyn SubAgentHost>,
    registry: Arc<TaskRegistry>,
    agent_registry: Arc<AgentRegistry>,
    parent_agent_id: impl Into<String>,
    on_worker_complete: Option<WorkerNotify>,
    catalog: Option<Arc<AgentCatalog>>,
) -> Vec<Arc<dyn AgentTool>> {
    let parent_agent_id = parent_agent_id.into();
    // 声明根智能体并注入 SpawnAgent 的父级关联，形成 spawn 树。
    agent_registry.set_root_agent(&parent_agent_id);
    let mut worker = WorkerTool::new(Arc::clone(&host), Arc::clone(&registry));
    if let Some(notify) = on_worker_complete {
        worker = worker.with_on_complete(notify);
    }
    let mut delegate = DelegateTaskTool::new(Arc::clone(&host))
        .with_registry(Arc::clone(&agent_registry))
        .with_parent_id(&parent_agent_id);
    if let Some(catalog) = catalog {
        delegate = delegate.with_catalog(catalog);
    }
    vec![Arc::new(delegate), Arc::new(worker), Arc::new(TaskStatusTool::new(registry))]
}

/// 聚合所有广场专家工具（绑定到专家存储端口 + 子 Agent 宿主）。
pub fn expert_tools(
    store: Arc<dyn ExpertAgentStore>,
    host: Arc<dyn SubAgentHost>,
) -> Vec<Arc<dyn AgentTool>> {
    ExpertTools::new(store, host).tools()
}