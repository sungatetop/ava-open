//! 智能体编排模块（对齐 Dify Workflow/Agent 语义）。
//!
//! 面向终端用户的可视化图编排：DAG 图（含 Loop back 边 / on_error 错误分支）的
//! 定义、校验、调度执行与实时进度推送。
//!
//! 分层：
//! - `model`：数据模型（节点/边/图/会话/事件）与节点类型端口元数据。
//! - `storage`：会话 JSON 持久化 + 独立工作空间管理（原子写）。
//! - `cycle`：环检测（Kahn 拓扑，Loop back 边豁免）。
//! - `strategy`：节点输入处理策略链（占位符/隐式注入/自动追加）。
//! - `template`：图模板引擎（`{{#node.var#}}` 变量池引用 + 命名占位符，对齐 Dify）。
//! - `executor`：图执行引擎（wave 并行 + 增量执行 + 错误路由 + 取消）。
//! - `handler`：各节点类型执行逻辑（Agent/Router/Loop/Http/…）。
//! - `service`：业务服务（CRUD + 图校验 + 执行调度 + 节点 LLM 环境）。
//!
//! # Soul 语义映射（Dify Agent Soul → Ava 落点）
//!
//! Dify 中 Workflow Agent 节点通过绑定 Agent Soul（声明式人格/工具/技能/模型配置）
//! 获得 Agent 能力；ava 不新建实体，编排 Agent 节点绑定广场智能体（`AgentDef`）
//! 即等价于 Soul 委托，映射关系如下（修改对应实现时须同步本表）：
//!
//! | Dify Agent Soul | Ava 落点 | 说明 |
//! | --- | --- | --- |
//! | `prompt.system_prompt` | `AgentDef.agent_background`（+ agent_role/agent_name/traits/domain 经 `agents::compile_system_prompt` 拼接） | 系统提示词为人格主载体 |
//! | `tools` | `AgentDef.tools` + 节点级 `tools` 白名单收缩（MCP 前缀过滤） | 节点只能收窄，不能越权扩容 |
//! | `skills` | `AgentDef.skills` + 节点级 `skills`（连线覆盖管道） | 技能经系统提示词注记声明 |
//! | `model` | 节点级 `model_id` / `temperature` / `max_tokens` | **语义差异**：模型选择留在编排节点——AgentDef 面向群聊/主对话复用，模型属会话级选择 |
//! | `knowledge` | — | 暂缓（出现真实知识库需求再立项） |
//! | `human`（HITL） | — | 暂缓（human_input 一等节点为远期项） |
//! | `env` / `config` | — | 暂缓（Workflow 级环境变量为远期项） |
//!
//! 与 Dify agent_v2 的执行差异：Dify 后端可暂停/重放单次 backend run；
//! ava AgentLoop 无重放原语，失败编排的 RETRY 为整节点重跑（预算内）。

pub mod cycle;
pub mod dsl;
pub mod executor;
pub mod handler;
pub mod model;
pub mod service;
pub mod storage;
pub mod strategy;
pub mod template;
pub mod tool;
pub mod turn;

pub use model::{
    Edge, GraphPhase, GraphProgress, Node, NodeKind, NodeMetadata, NodeStatus, NodeType,
    OrchestrationEvent, OrchestrationGraph, OrchestrationSession, Port, PortDataType, PortPriority,
    Position, RunDetail, RunJournalEvent, RunState, RunSummary, SessionStatus, SessionSummary,
    UsageStats, VersionSummary,
};
pub use service::OrchestrationService;
pub use storage::OrchestrationStore;
pub use tool::OrchestrationRunTool;
pub use turn::{OrchestrationTurnHost, OrchestrationTurnRequest, ToolCallTrace};
