//! 子代理宿主的会话接线（M9b，设计 `docs/ava-server/modules/subagent/ava-m9-subagent-design.md` §6）。
//!
//! 主装配（`assembly::assemble`）在 [`SubagentWiring`] 存在时经 [`build_session_host`]
//! 构造宿主，并挂载编排工具（SpawnAgent / Worker / TaskStatus）与专家工具族；
//! 子代理进度经 `SubAgentProgressFn` 桥到 [`SessionEvent::SubagentProgress`]（label =
//! agent_type，转发语义同会话层 `sessions/registry.rs`）。

use std::sync::Arc;

use ava_harness::agents::{AgentCatalog, AgentRegistry, SubAgentHost, TaskRegistry};
use ava_harness::LlmStream;
use ava_toolkit::ExpertAgentStore;

use super::gate::PlanGateProbe;
use super::host::ParentApproval;
use super::SubAgentHostImpl;
use crate::assembly::{AssemblyDeps, AssemblyInput};
use crate::bridges::subagent::SubagentEmitter;
use crate::session_run::SessionEvent;

/// 子代理接线包（主装配可选扩展；`None` = 不挂编排工具）。
#[derive(Clone)]
pub struct SubagentWiring {
    /// 子代理事件发射器（WS 映射：started/progress/done 1:1 前端契约）。
    pub emitter: SubagentEmitter,
    /// 父会话审批组件（Inherit 桥来源；`None` = 子代理无审批通道）。
    pub parent_approval: Option<ParentApproval>,
    /// plan 门禁探针（父会话 plan 模式激活时子代理强制只读，即使 Trusted）。
    pub plan_gate: Option<PlanGateProbe>,
    /// 后台 worker 任务注册表（跨 turn 存活；与主会话共享同一实例）。
    pub task_registry: Arc<TaskRegistry>,
    /// 专家存储端口（`Some` 时挂专家工具族：List/Search/Create/DelegateToExpert）。
    pub expert_store: Option<Arc<dyn ExpertAgentStore>>,
    /// 团队协作工具开关（P2-1）：`true` 时主装配面追加
    /// teammate/TeamStatus/SendMessage/Inbox（默认 false，行为不变）。
    pub team_tools_enabled: bool,
    /// worktree 管理器（P2-2）：`Some` 时子代理 `isolation: "worktree"` 可建树；
    /// `None` = 非 git 工作区（请求隔离时硬失败）。
    pub worktree_manager: Option<Arc<ava_worktree::WorktreeManager>>,
    /// LLM 流覆盖（生产 `None` = 从 provider 解析；测试/嵌入场景直注）。
    pub llm: Option<Arc<dyn LlmStream>>,
}

/// 主装配用子代理宿主构造（设计 §6 M9b）：装配依赖快照 + catalog（内置 +
/// `.ava/agents/*.md|*.json` 项目自定义）+ 共享注册中心 + sidechain 落盘目录 +
/// 权限/门禁/进度接线。
///
/// 返回 `(宿主, 目录快照)`：目录快照供编排工具（SpawnAgent）动态生成
/// `subagentType` 清单，与宿主分派共用同一份。
pub fn build_session_host(
    deps: &AssemblyDeps,
    input: &AssemblyInput,
    wiring: &SubagentWiring,
    agent_registry: Arc<AgentRegistry>,
) -> (Arc<dyn SubAgentHost>, Arc<AgentCatalog>) {
    // sidechain 落盘：主会话 transcript 同级 `subagents/` 子目录
    // （`<分区>/projects/<project-dir>`，registry.rs 同型推导；登录落用户分区）。
    let store_dir =
        ava_harness::transcript::SessionStore::in_partition(&deps.partition, &input.workspace_path)
            .map(|s| s.store_dir)
            .unwrap_or_else(|_| deps.partition.projects());

    // catalog：内置 < 项目自定义（`.ava/agents/*.md|*.json`，后注册覆盖同类型）；
    // 加载失败仅告警不阻塞装配。
    let mut catalog = AgentCatalog::new();
    catalog.register_all(ava_harness::agents::builtin_agents());
    let agents_dir = input.workspace_path.join(".ava").join("agents");
    let (agents_md, failed_md) = ava_harness::agents::load_agents_from_dir(
        &agents_dir,
        ava_harness::agents::AgentSource::Project,
    );
    let (agents_json, failed_json) = ava_harness::agents::load_agents_from_json(
        &agents_dir,
        ava_harness::agents::AgentSource::Project,
    );
    for f in failed_md.iter().chain(failed_json.iter()) {
        tracing::warn!("加载项目自定义智能体失败: {f}");
    }
    catalog.register_all(agents_md);
    catalog.register_all(agents_json);
    let catalog = Arc::new(catalog);

    // 进度桥：SubAgentProgress → `subagent_progress`（label = agent_type，
    // WS 转发字段同会话层 `sessions/registry.rs`）。
    let emitter = wiring.emitter.clone();
    let on_progress: ava_harness::agents::SubAgentProgressFn = Box::new(move |p| {
        emitter(&SessionEvent::SubagentProgress {
            label: p.agent_type,
            agent_id: p.agent_id,
            thought: p.thought,
            thought_thinking: p.thought_thinking,
            last_tool: p.last_tool,
            last_tool_args: p.last_tool_args,
            last_tool_status: p.last_tool_status,
            last_tool_result: p.last_tool_result,
            tool_count: p.tool_count,
            tokens: p.tokens,
        });
    });

    let mut host = SubAgentHostImpl::new(
        deps.snapshot(),
        input.workspace_path.clone(),
        &deps.default_model,
    )
    .with_catalog(Arc::clone(&catalog))
    .with_registry(agent_registry)
    .with_store_dir(store_dir)
    .with_progress(on_progress);
    if let Some(parent) = &wiring.parent_approval {
        host = host.with_parent_approval(parent.clone());
    }
    if let Some(probe) = &wiring.plan_gate {
        host = host.with_plan_gate(Arc::clone(probe));
    }
    if let Some(manager) = &wiring.worktree_manager {
        host = host.with_worktree_manager(Arc::clone(manager));
    }
    if let Some(llm) = &wiring.llm {
        host = host.with_llm(Arc::clone(llm));
    }
    // 主会话 id（R2.2）：身份化 sidechain 文件名作用域 `named-<前 8 位>-<identity>`；
    // workflow 等无会话场景不注入，作用域退化为 `wf`。
    if let Some(sid) = &input.session_id {
        host = host.with_main_session_id(sid.clone());
    }
    (Arc::new(host), catalog)
}
