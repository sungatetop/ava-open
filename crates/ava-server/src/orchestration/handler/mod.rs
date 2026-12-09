//! 节点处理器工厂（对齐 Dify `NodeMapping` + `BaseNode` 设计模式）。
//!
//! 每种节点类型对应一个处理器实现（[`NodeHandler`]，对齐 Dify `BaseNode`
//! 抽象基类），统一经 [`node_handler`] 工厂按类型创建（对齐 Dify
//! `node_classes_mapping: dict[NodeType, type[BaseNode]]`），以统一接口执行
//! （对齐 `BaseNode._run`）。
//!
//! 按节点家族拆分（对齐 Dify `nodes/` 目录）：
//! - [`sources`]：配置透传家族（Start/End/文本/知识库/选择器/参数等）；
//! - [`agent`]：LLM 节点（Prompt+单轮，对齐 Dify LlmNode）与 Agent 节点
//!   （Agent Loop 工具循环，对齐 Dify AgentNode）；
//! - [`routing`]：控制流家族（Router/SemanticRouter/Loop/Join）；
//! - [`actions`]：外部动作家族（Http/Error）；
//! - [`creative`]：创作生成家族（文生图/图生视频/TTS 等 12 节点共用处理器）；
//! - [`comfy`]：ComfyUI 工作流执行节点；
//! - [`templates`]：节点内 `{{path.field}}` 模板渲染辅助。

mod actions;
mod agent;
mod comfy;
pub(crate) mod cond_eval;
mod creative;
// 人工输入（HITL）家族（human_input 表单暂停/恢复；executor 读取 sentinel 键）。
pub(crate) mod human_input;
// 迭代容器子图执行器（逐轮调度容器内子图，对齐 Dify IterationNode）。
mod iteration;
pub(crate) mod output_check;
mod routing;
mod sources;
mod templates;

// 自动入参 image 校验（invoke 注入前 fail fast；service 层复用 Start 规则）。
pub(crate) use sources::validate_image_value;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use super::executor::GraphExecutor;
use super::model::NodeType;

/// 节点执行上下文：executor 引用 + 当前节点标识 + 公共取数辅助
/// （对齐 Dify BaseNode 持有的 graph runtime 上下文）。
pub(crate) struct NodeContext<'a> {
    pub executor: &'a GraphExecutor,
    pub node_id: &'a str,
    /// 迭代轮池作用域（仅容器子节点执行时注入，主循环路径恒为 None）：
    /// 本轮轮池（迭代开始输出 + 已完成子节点输出），变量解析优先于主池。
    pub round_scope: Option<HashMap<String, Value>>,
}

impl NodeContext<'_> {
    /// 取当前节点 config（clone 出锁外使用）。
    ///
    /// 以执行图为准（invoke 时为发布快照；draft run 为 session.graph）。
    pub(crate) async fn config(&self) -> Result<Option<Value>, String> {
        let session = self.executor.session.lock().await;
        self.executor
            .exec_graph(&session)
            .nodes
            .iter()
            .find(|n| n.id == self.node_id)
            .map(|n| n.config.clone())
            .ok_or_else(|| format!("Node {} not found", self.node_id))
    }

    /// 取当前节点 label（以执行图为准，同 config）。
    pub(crate) async fn label(&self) -> Result<String, String> {
        let session = self.executor.session.lock().await;
        self.executor
            .exec_graph(&session)
            .nodes
            .iter()
            .find(|n| n.id == self.node_id)
            .map(|n| n.label.clone())
            .ok_or_else(|| format!("Node {} not found", self.node_id))
    }

    /// 变量池快照（`node_id → 节点输出`）：模板 `{{#node.var#}}` 引用数据源。
    ///
    /// 迭代容器子节点执行时叠加 `round_scope`（轮池优先）：变量解析先读本轮
    /// 轮池（迭代开始输出 + 本轮子节点输出），未命中的键回退主池——逐轮隔离
    /// （并行轮次互不串扰）的同时保留对图级命名空间（env/conversation 等）的引用。
    pub(crate) async fn pool(&self) -> HashMap<String, Value> {
        let mut pool = self.executor.pool_snapshot().await;
        if let Some(scope) = &self.round_scope {
            for (k, v) in scope {
                pool.insert(k.clone(), v.clone());
            }
        }
        pool
    }

    /// 运行入参快照（Start 节点变量注入源，clone 出锁外使用）。
    pub(crate) fn start_inputs(&self) -> Value {
        self.executor.start_inputs().clone()
    }
}

/// 节点处理器统一接口（对齐 Dify `BaseNode._run`）。
///
/// 以显式装箱 future 保持对象安全（工厂返回 trait object），避免
/// `#[async_trait]` 宏；实现体经 `Box::pin(async move { ... })` 提供。
pub(crate) trait NodeHandler: Send + Sync {
    /// 执行节点：输入为上游汇聚数据，输出携带 `__matched_port` 的结果对象。
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>>;
}

/// 节点处理器工厂映射（对齐 Dify `NodeMapping`：NodeType → 处理器实例）。
pub(crate) fn node_handler(node_type: &NodeType) -> Box<dyn NodeHandler> {
    // 创作生成家族：NodeType 与 CreativeTaskType 同名映射，12 节点共用一个
    // 处理器（见 [`super::model::creative_task_of`]），在此统一接管。
    if let Some(task_type) = super::model::creative_task_of(node_type) {
        return Box::new(creative::CreativeGenHandler::new(task_type));
    }
    match node_type {
        NodeType::Start => Box::new(sources::StartHandler),
        NodeType::End => Box::new(sources::EndHandler),
        NodeType::Llm => Box::new(agent::LlmHandler),
        NodeType::Agent => Box::new(agent::AgentHandler),
        NodeType::Router => Box::new(routing::RouterHandler),
        NodeType::SemanticRouter => Box::new(routing::SemanticRouterHandler),
        NodeType::Loop => Box::new(routing::LoopHandler),
        NodeType::Join => Box::new(routing::JoinHandler),
        NodeType::TextInput => Box::new(sources::PassthroughHandler),
        NodeType::TextAssign => Box::new(sources::TextAssignHandler),
        NodeType::KnowledgeBase => Box::new(sources::KnowledgeBaseHandler),
        NodeType::Assign => Box::new(sources::AssignHandler),
        NodeType::Aggregator => Box::new(sources::AggregatorHandler),
        NodeType::HumanInput => Box::new(human_input::HumanInputHandler),
        NodeType::File | NodeType::Image => Box::new(sources::FileHandler),
        NodeType::Http => Box::new(actions::HttpHandler),
        NodeType::Error => Box::new(actions::ErrorHandler),
        NodeType::ComfyWorkflow => Box::new(comfy::ComfyWorkflowHandler),
        // 迭代容器：子图逐轮执行器；迭代开始子节点不独立执行（由容器按轮注入
        // 输出），被意外调度即 fail-fast。
        NodeType::Iteration => Box::new(iteration::IterationHandler),
        NodeType::IterationStart => Box::new(actions::PendingHandler),
        // 创作变体已由 creative_task_of 统一接管，此分支仅为编译穷尽兜底。
        _ => unreachable!("unmapped node type: {node_type:?}"),
    }
}

/// 按节点类型分发执行（executor 唯一调用入口，签名保持稳定）。
///
/// `round_scope`：迭代容器子节点执行时注入本轮轮池（变量解析优先于主池，
/// 逐轮隔离）；主循环路径传 `None`。
pub(crate) async fn dispatch(
    executor: &GraphExecutor,
    node_id: &str,
    node_type: &NodeType,
    input_data: Value,
    round_scope: Option<HashMap<String, Value>>,
) -> Result<Value, String> {
    let ctx = NodeContext {
        executor,
        node_id,
        round_scope,
    };
    node_handler(node_type).run(ctx, input_data).await
}
