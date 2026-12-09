//! 编排业务服务：CRUD + 图校验 + 执行调度 + 节点 LLM 环境。
//!
//! 职责对齐 `AgentTeamService` 的分层模式：
//! - **CRUD**：创建（默认 Start/End 骨架图）/列表/读取/重命名/删除（含独立工作空间）。
//! - **图校验**：更新图时执行环检测（back 边豁免）与节点/边引用一致性校验。
//! - **执行调度**：`run` 在后台 tokio task 中驱动 `GraphExecutor`（wave 并行 +
//!   增量执行），执行器注册到 `running` 供 `stop` 取消。
//! - **节点 LLM 环境**：`run_node_llm` 为 Agent/SemanticRouter/Loop 节点提供模型
//!   调用——每个节点复用一个 `SessionService` 会话（编排工作空间内），保留跨迭代
//!   上下文；agent_id 绑定广场智能体时注入其系统提示词。
//!
//! `active_workspace` 为动态状态，由路由层从 `state.active_workspace()` 读取后传入，
//! 本服务不持有（避免缓存过期，对齐 AgentTeamService）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};

use ava_creative::CreativeManager;
use ava_harness::transcript::UserPartition;
use chrono::Utc;
use serde_json::Value;
use tokio::sync::{broadcast, Mutex, RwLock};
use tracing::{info, warn};

use super::turn::{OrchestrationTurnHost, OrchestrationTurnRequest};
use crate::agents::{compile_system_prompt, AgentManager};

use super::cycle;
use super::dsl;
use super::executor::GraphExecutor;
use super::handler::validate_image_value;
use super::model::{
    AggregatorNodeConfig, DeclaredOutputDef, Edge, EndOutputDef, HumanFieldType, HumanInputConfig,
    JoinStrategy, Node, NodeLlmRequest, NodeStatus, NodeType, OrchestrationEvent,
    OrchestrationGraph, OrchestrationSession, OutputFailureAction, Position, PublishInfo,
    PublishedSnapshot, RunDetail, RunJournalEvent, RunState, RunSummary, SessionStatus,
    SessionSummary, StartVarType, StartVariableDef, UsageStats, VarTarget, VersionSummary,
    CONVERSATION_NODE_ID, ENV_NODE_ID,
};
use super::storage::{find_session_file, OrchestrationStore};

/// 落盘一个新会话记录（新 id + 独立工作空间 + 空白运行态；create/import 共用）。
fn persist_new_session(
    store: &OrchestrationStore,
    name: String,
    description: Option<String>,
    graph: OrchestrationGraph,
) -> Result<OrchestrationSession, String> {
    let id = uuid::Uuid::new_v4().to_string();
    // 独立工作空间（物理隔离，Agent 节点会话与文件产物落点）。
    let ws = store.ensure_workspace(&id)?;
    let now = Utc::now().to_rfc3339();
    let session = OrchestrationSession {
        id,
        name,
        description,
        workspace_path: ws.to_string_lossy().to_string(),
        graph,
        status: SessionStatus::Idle,
        created_at: now.clone(),
        updated_at: now,
        total_usage: UsageStats::default(),
        publish: None,
        conversation_variables: HashMap::new(),
    };
    store.save_session(&session)?;
    Ok(session)
}

/// 图结构校验：节点 id 唯一 + 边引用一致性 + 环检测（back 边豁免）。
///
/// update_graph（保存草稿）与 publish（发布快照）共用同一套校验。
fn validate_graph(graph: &OrchestrationGraph) -> Result<(), String> {
    // 节点 id 唯一性 + 保留命名空间（env/conversation 为变量池虚拟节点 id，
    // 与 Dify variable_prefixes 对齐，真实节点不得占用）。
    let mut seen = std::collections::HashSet::new();
    for node in &graph.nodes {
        if !seen.insert(node.id.as_str()) {
            return Err(format!("节点 id 重复: {}", node.id));
        }
        if node.id == ENV_NODE_ID || node.id == CONVERSATION_NODE_ID {
            return Err(format!(
                "节点 id {node_id} 为变量命名空间保留字，不可使用",
                node_id = node.id
            ));
        }
    }
    // Start 节点唯一（对齐 Dify「已有 Start 即不可再添加」的画布拦截语义，
    // 后端兜底拒绝：运行时 Start 与无入边源节点均为根并行执行，多 Start 会
    // 被静默二次执行）。0 个不在此拦截——搭建期允许暂无 Start，存在性由
    // 发布前置校验（publish）负责。
    let start_count = graph
        .nodes
        .iter()
        .filter(|n| n.node_type == NodeType::Start)
        .count();
    if start_count > 1 {
        return Err(format!(
            "图中最多允许一个 Start 节点（当前 {start_count} 个）"
        ));
    }
    // 边引用一致性。
    for edge in &graph.edges {
        if !seen.contains(edge.source.as_str()) {
            return Err(format!("边 {} 的 source {} 不存在", edge.id, edge.source));
        }
        if !seen.contains(edge.target.as_str()) {
            return Err(format!("边 {} 的 target {} 不存在", edge.id, edge.target));
        }
    }
    // 迭代容器边界校验（parent_id 从属 + 子图隔离）。
    validate_containers(graph)?;
    // 节点输出声明校验（LLM output_schema / Agent declared_outputs / End outputs）。
    for node in &graph.nodes {
        validate_declared_outputs(&node.id, &node.declared_outputs())?;
        validate_end_outputs(&node.id, &node.end_outputs())?;
    }
    // 跨 End 重名输出校验（对齐 Dify checklist duplicateOutputVariable）：
    // 多个 End 声明同名输出变量时 structured_outputs 合并将静默覆盖，
    // 保存/发布即拒绝以显式暴露冲突。
    let mut end_output_owners: Vec<(String, Vec<&str>)> = Vec::new();
    for node in &graph.nodes {
        if node.node_type != NodeType::End {
            continue;
        }
        for d in node.end_outputs() {
            match end_output_owners
                .iter_mut()
                .find(|(name, _)| *name == d.name)
            {
                Some((_, owners)) => owners.push(node.id.as_str()),
                None => end_output_owners.push((d.name, vec![node.id.as_str()])),
            }
        }
    }
    if let Some((name, owners)) = end_output_owners
        .iter()
        .find(|(_, owners)| owners.len() > 1)
    {
        return Err(format!(
            "输出变量名 {name} 在多个 End 节点重复（{}），合并输出将相互覆盖，请重命名",
            owners.join("、")
        ));
    }
    // 环境变量校验（名称合法且唯一，对齐 Dify EnvironmentVariable 约束）。
    validate_env_vars(graph)?;
    // assign 写回 / aggregator sources / join 策略的节点配置校验。
    for node in &graph.nodes {
        match node.node_type {
            NodeType::Assign => {
                let write_to = node
                    .config
                    .as_ref()
                    .and_then(|c| c.get("write_to"))
                    .and_then(|v| v.as_str());
                if let Some(name) = write_to {
                    if !DeclaredOutputDef::is_valid_name(name) {
                        return Err(format!(
                            "节点 {} 写回变量名 {} 非法（须匹配 ^[A-Za-z_][A-Za-z0-9_]*$）",
                            node.id, name
                        ));
                    }
                }
            }
            NodeType::Aggregator => {
                let parsed: Option<AggregatorNodeConfig> = node
                    .config
                    .as_ref()
                    .and_then(|c| serde_json::from_value(c.clone()).ok());
                for (i, selector) in parsed
                    .map(|c| c.sources)
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                {
                    if selector.is_empty() || selector.iter().any(String::is_empty) {
                        return Err(format!("节点 {} 第 {} 个来源选择器为空", node.id, i + 1));
                    }
                }
            }
            NodeType::Join => {
                if let Some(config) = node.config.as_ref() {
                    let strategy = config.get("strategy");
                    let valid = strategy
                        .is_none_or(|v| serde_json::from_value::<JoinStrategy>(v.clone()).is_ok());
                    if !valid {
                        return Err(format!(
                            "节点 {} 的 join 策略非法（合法值：wait_all / wait_any）",
                            node.id
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    // 环检测（back 边豁免）。
    cycle::detect_cycle(graph)
}

/// 迭代容器边界校验（对齐 Dify ITERATION 子图约束）：
/// - `parent_id` 必须指向存在的 iteration 容器（普通节点不得悬空指定父节点）；
/// - 容器内禁止 start / end / 嵌套 iteration；
/// - iteration_start 只能存在于容器内，每个容器有且仅有一个；
/// - 容器内外禁止直接连边，同容器的子图边不得跨容器（数据只经容器进出）。
fn validate_containers(graph: &OrchestrationGraph) -> Result<(), String> {
    let node_by_id: std::collections::HashMap<&str, &Node> =
        graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    for node in &graph.nodes {
        match node.parent_id.as_deref() {
            Some(pid) => {
                let parent = node_by_id
                    .get(pid)
                    .ok_or_else(|| format!("节点 {} 的 parent_id {pid} 不存在", node.id))?;
                if parent.node_type != NodeType::Iteration {
                    return Err(format!("节点 {} 的 parent_id {pid} 不是迭代容器", node.id));
                }
                if matches!(
                    node.node_type,
                    NodeType::Start | NodeType::End | NodeType::Iteration
                ) {
                    return Err(format!(
                        "节点 {} 不可放入迭代容器（类型 {:?}）",
                        node.id, node.node_type
                    ));
                }
            }
            None => {
                if node.node_type == NodeType::IterationStart {
                    return Err(format!(
                        "节点 {} 为迭代开始节点，必须位于迭代容器内",
                        node.id
                    ));
                }
            }
        }
    }
    // 每个容器必须有且仅有一个迭代开始子节点。
    for container in graph
        .nodes
        .iter()
        .filter(|n| n.node_type == NodeType::Iteration)
    {
        let starts = graph
            .nodes
            .iter()
            .filter(|n| {
                n.parent_id.as_deref() == Some(container.id.as_str())
                    && n.node_type == NodeType::IterationStart
            })
            .count();
        if starts != 1 {
            return Err(format!(
                "迭代容器 {} 必须有且仅有一个迭代开始子节点（当前 {starts} 个）",
                container.id
            ));
        }
    }
    // 子图隔离：边不得跨越容器边界，也不得连接不同容器的子节点。
    for edge in &graph.edges {
        let (src, dst) = (
            node_by_id.get(edge.source.as_str()),
            node_by_id.get(edge.target.as_str()),
        );
        if let (Some(s), Some(d)) = (src, dst) {
            let s_in = s.parent_id.is_some();
            let d_in = d.parent_id.is_some();
            if s_in != d_in {
                return Err(format!(
                    "边 {} 跨越迭代容器边界（{} → {}）：子图数据只经容器进出",
                    edge.id, edge.source, edge.target
                ));
            }
            if s_in && s.parent_id != d.parent_id {
                return Err(format!(
                    "边 {} 连接不同迭代容器的子节点（{} → {}）",
                    edge.id, edge.source, edge.target
                ));
            }
        }
    }
    Ok(())
}

/// 环境变量校验：name 合法且图内唯一（env 命名空间键）。
fn validate_env_vars(graph: &OrchestrationGraph) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for v in &graph.environment_variables {
        if !seen.insert(v.name.as_str()) {
            return Err(format!("环境变量名重复: {}", v.name));
        }
        if !DeclaredOutputDef::is_valid_name(&v.name) {
            return Err(format!(
                "环境变量名 {} 非法（须匹配 ^[A-Za-z_][A-Za-z0-9_]*$）",
                v.name
            ));
        }
    }
    Ok(())
}

/// 输出声明逐条校验：name 唯一且合法、UseDefault 必带 default_value、
/// 重试预算 ≤10（对齐 Dify DeclaredOutputConfig 约束）。
fn validate_declared_outputs(node_id: &str, decls: &[DeclaredOutputDef]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for d in decls {
        if !seen.insert(d.name.as_str()) {
            return Err(format!("节点 {node_id} 输出名重复: {}", d.name));
        }
        if !DeclaredOutputDef::is_valid_name(&d.name) {
            return Err(format!(
                "节点 {node_id} 输出名 {} 非法（须匹配 ^[A-Za-z_][A-Za-z0-9_]*$）",
                d.name
            ));
        }
        if d.failure.on_failure == OutputFailureAction::UseDefault
            && d.failure.default_value.is_none()
        {
            return Err(format!(
                "节点 {node_id} 输出 {} on_failure=default_value 但未提供 default_value",
                d.name
            ));
        }
        if d.failure.retry.max_retries > 10 {
            return Err(format!(
                "节点 {node_id} 输出 {} max_retries 不得超过 10",
                d.name
            ));
        }
    }
    Ok(())
}

/// End 输出声明校验：name 合法且节点内唯一、value_selector 非空
/// （对齐 Dify End outputs 的 VariableSelector 约束）。
fn validate_end_outputs(node_id: &str, decls: &[EndOutputDef]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for d in decls {
        if !seen.insert(d.name.as_str()) {
            return Err(format!("节点 {node_id} 输出变量名重复: {}", d.name));
        }
        if !DeclaredOutputDef::is_valid_name(&d.name) {
            return Err(format!(
                "节点 {node_id} 输出变量名 {} 非法（须匹配 ^[A-Za-z_][A-Za-z0-9_]*$）",
                d.name
            ));
        }
        if d.value_selector.is_empty() {
            return Err(format!(
                "节点 {node_id} 输出变量 {} 缺少 value_selector",
                d.name
            ));
        }
    }
    Ok(())
}

/// Start content 端口的隐式变量名（`start_output` 会消费 `inputs.content`，
/// 自动变量命名须避开，防止串扰 Start 语义）。
const START_IMPLICIT_CONTENT_VAR: &str = "content";

/// 输入类节点 → 自动提取变量参数（var_type, config 字段名）。
/// knowledge_base 的 kb_id 是资源 ID 非数据入参，不提取。
fn auto_var_target(t: &NodeType) -> Option<(StartVarType, &'static str)> {
    match t {
        NodeType::TextInput => Some((StartVarType::Text, "content")),
        NodeType::File => Some((StartVarType::Text, "file_path")),
        NodeType::Image => Some((StartVarType::Image, "file_path")),
        _ => None,
    }
}

/// 提取输入模式（发布时调用）：Start 显式变量（config.variables）在前原样
/// 保留，输入类节点（text_input/file/image）自动提取追加在后——
/// - 命名：节点 label（trim 后非空）否则 node_id；与已有变量名或 Start 隐式
///   `content` 冲突 → 跳过该条（warn，不静默改名）；
/// - 一律 `required=false`：覆盖式语义（不传则用节点 config 原值）；
/// - `target` 指向节点 config 字段（invoke 时覆盖式注入）。
///
/// 无 Start/无 variables/格式非法时显式部分为空表（由 Start handler 运行时兜底）。
fn extract_input_schema(graph: &OrchestrationGraph) -> Vec<StartVariableDef> {
    let mut vars: Vec<StartVariableDef> = graph
        .nodes
        .iter()
        .find(|n| n.node_type == NodeType::Start)
        .and_then(|n| n.config.as_ref())
        .and_then(|c| c.get("variables"))
        .and_then(|v| serde_json::from_value::<Vec<StartVariableDef>>(v.clone()).ok())
        .unwrap_or_default();
    let mut names: std::collections::HashSet<String> =
        vars.iter().map(|v| v.name.clone()).collect();
    names.insert(START_IMPLICIT_CONTENT_VAR.to_string());
    for node in &graph.nodes {
        let Some((var_type, field)) = auto_var_target(&node.node_type) else {
            continue;
        };
        let name = match node.label.trim() {
            "" => node.id.clone(),
            label => label.to_string(),
        };
        if !names.insert(name.clone()) {
            warn!(node_id = %node.id, name = %name, "自动输入参数命名冲突，发布时跳过");
            continue;
        }
        vars.push(StartVariableDef {
            name: name.clone(),
            label: name,
            var_type,
            required: false,
            description: None,
            target: Some(VarTarget::Config {
                node_id: node.id.clone(),
                field: field.to_string(),
            }),
        });
    }
    vars
}

/// invoke 自动入参注入（纯函数便于单测）：对 input_schema 中带 `target` 的
/// 变量，若 `inputs` 提供了同名键则写目标节点 config 字段（覆盖式）；未提供
/// 不动图。text/image 取值类型与 Start 规则对齐（校验失败整体报错，fail fast）。
fn inject_auto_inputs(
    graph: &OrchestrationGraph,
    schema: &[StartVariableDef],
    inputs: &Value,
) -> Result<OrchestrationGraph, String> {
    let mut graph = graph.clone();
    let Some(provided) = inputs.as_object() else {
        return Ok(graph);
    };
    for var in schema.iter().filter(|v| v.target.is_some()) {
        let Some(value) = provided.get(&var.name) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Some(VarTarget::Config { node_id, field }) = &var.target else {
            continue;
        };
        match var.var_type {
            StartVarType::Text => {
                if !value.is_string() {
                    return Err(format!("入参 {} 类型不符（应为字符串）", var.name));
                }
            }
            StartVarType::Image => validate_image_value(&var.name, value)?,
        }
        let Some(node) = graph.nodes.iter_mut().find(|n| &n.id == node_id) else {
            continue;
        };
        let config = node
            .config
            .get_or_insert_with(|| Value::Object(Default::default()));
        let Some(map) = config.as_object_mut() else {
            return Err(format!(
                "节点 {node_id} 配置异常（非对象），无法注入 {}",
                var.name
            ));
        };
        map.insert(field.clone(), value.clone());
    }
    Ok(graph)
}

/// 编排服务。
pub struct OrchestrationService {
    data_dir: PathBuf,
    /// 当前座位槽：请求期分区解析按座位（未登录回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
    /// 默认工作空间根（`active_workspace` 缺省时回退）。
    workspace_root: PathBuf,
    /// 编排回合宿主端口（会话层实现；节点聊天会话装配与 LLM 回合驱动）。
    sessions: Arc<dyn OrchestrationTurnHost>,
    /// 广场智能体管理（Agent 节点绑定智能体时编译系统提示词）。
    agents: Arc<AgentManager>,
    /// 创作任务管理（创作生成家族节点提交/轮询生成任务，如文生图/TTS）。
    creative: Arc<CreativeManager>,
    /// ComfyUI 连接服务弱引用（attach 时回填；ComfyWorkflow 节点执行经它取用，
    /// 同 sessions/workflow/orchestration 的弱引用模式）。
    comfy: OnceLock<Weak<crate::comfy_service::ComfyService>>,
    /// 事件广播（orchestration_id → Sender，WS 订阅）。
    broadcast: RwLock<HashMap<String, broadcast::Sender<OrchestrationEvent>>>,
    /// 运行中的执行器（orchestration_id → executor，供 stop 取消）。
    running: RwLock<HashMap<String, Arc<GraphExecutor>>>,
    /// 节点聊天会话缓存（workspace+node_id → chat session id，跨迭代复用上下文）。
    node_chat_sessions: Mutex<HashMap<String, String>>,
}

impl OrchestrationService {
    pub fn new(
        data_dir: PathBuf,
        seat: Arc<crate::seat::SeatSlot>,
        workspace_root: PathBuf,
        sessions: Arc<dyn OrchestrationTurnHost>,
        agents: Arc<AgentManager>,
        creative: Arc<CreativeManager>,
    ) -> Self {
        Self {
            data_dir,
            seat,
            workspace_root,
            sessions,
            agents,
            creative,
            comfy: OnceLock::new(),
            broadcast: RwLock::new(HashMap::new()),
            running: RwLock::new(HashMap::new()),
            node_chat_sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 创作任务管理器（创作生成家族节点处理器经 executor.env 取用）。
    pub fn creative_manager(&self) -> &Arc<CreativeManager> {
        &self.creative
    }

    /// 回填 ComfyUI 连接服务（启动期一次；构造顺序 comfy 晚于本服务）。
    pub fn attach_comfy(&self, comfy: Arc<crate::comfy_service::ComfyService>) {
        let _ = self.comfy.set(Arc::downgrade(&comfy));
    }

    /// ComfyUI 连接服务（ComfyWorkflow 节点处理器经 executor.env 取用；
    /// 未 attach 或已释放 = None，节点执行时报可读配置缺失错误）。
    pub fn comfy_service(&self) -> Option<Arc<crate::comfy_service::ComfyService>> {
        self.comfy.get().and_then(Weak::upgrade)
    }

    /// 启动期修复：遗留 Running 状态标记为 Interrupted（进程重启后增量执行可恢复）。
    ///
    /// 分区由装配层显式传入（启动期登录态已由 `AuthService` 恢复，座位槽尚未绑定）。
    pub fn init(&self, partition: &UserPartition) {
        OrchestrationStore::new(partition, self.workspace_root.clone()).reconcile_running();
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
    fn partition(&self) -> UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 构造存储（active_workspace 为当前激活工作区，动态读取）。
    fn store(&self, active_workspace: &Path) -> OrchestrationStore {
        OrchestrationStore::new(&self.partition(), active_workspace.to_path_buf())
    }

    /// 取（或建立）某编排会话的事件广播通道。
    async fn broadcast_channel(&self, id: &str) -> broadcast::Sender<OrchestrationEvent> {
        let mut map = self.broadcast.write().await;
        map.entry(id.to_string())
            .or_insert_with(|| broadcast::channel(256).0)
            .clone()
    }

    /// 订阅某编排会话的事件（WS 推送）。
    pub async fn subscribe(
        &self,
        id: &str,
    ) -> Result<broadcast::Receiver<OrchestrationEvent>, String> {
        self.get(id).await?;
        let tx = self.broadcast_channel(id).await;
        Ok(tx.subscribe())
    }

    // ---- CRUD ----

    /// 创建编排会话：默认 Start/End 骨架图 + 独立工作空间。
    pub async fn create(
        &self,
        active_workspace: &Path,
        name: Option<String>,
        description: Option<String>,
    ) -> Result<OrchestrationSession, String> {
        let store = self.store(active_workspace);
        let display_name = name.unwrap_or_else(|| "未命名编排".to_string());

        // 默认骨架图：Start → End。
        let graph = OrchestrationGraph {
            version: 1,
            nodes: vec![
                Node {
                    id: "start".to_string(),
                    node_type: NodeType::Start,
                    label: "开始".to_string(),
                    config: Some(serde_json::json!({ "content": "" })),
                    position: Position { x: 80.0, y: 200.0 },
                    metadata: None,
                    parent_id: None,
                },
                Node {
                    id: "end".to_string(),
                    node_type: NodeType::End,
                    label: "结束".to_string(),
                    config: None,
                    position: Position { x: 640.0, y: 200.0 },
                    metadata: None,
                    parent_id: None,
                },
            ],
            edges: vec![Edge {
                id: uuid::Uuid::new_v4().to_string(),
                source: "start".to_string(),
                target: "end".to_string(),
                label: None,
                source_port: Some("content".to_string()),
                target_port: None,
                is_back_edge: None,
            }],
            ..Default::default()
        };

        let session = persist_new_session(&store, display_name, description, graph)?;
        info!(orchestration_id = %session.id, "创建编排会话");
        Ok(session)
    }

    /// 导出编排 DSL（YAML 文本 + 建议文件名，对齐 Dify App DSL export）。
    ///
    /// 仅导出定义态（name/description/graph）；运行态（status/usage/
    /// conversation_variables/publish）不导出。
    pub async fn export_dsl(&self, id: &str) -> Result<(String, String), String> {
        let session = self.get(id).await?;
        let yaml = dsl::to_yaml(&dsl::export_document(&session))?;
        Ok((format!("{}.yml", session.name), yaml))
    }

    /// 从 DSL 文本导入为新会话（对齐 Dify App DSL import）。
    ///
    /// kind/版本校验（过新即拒）→ 图结构 + 环境变量校验 → 新 id 落盘（名称
    /// 可用 `name` 覆盖，缺省用 DSL 内的 `app.name`）。
    pub async fn import_dsl(
        &self,
        active_workspace: &Path,
        content: &str,
        name: Option<String>,
    ) -> Result<OrchestrationSession, String> {
        let doc = dsl::parse_document(content)?;
        validate_graph(&doc.graph)?;
        validate_env_vars(&doc.graph)?;
        let store = self.store(active_workspace);
        let display_name = name.unwrap_or(doc.app.name);
        let session = persist_new_session(&store, display_name, doc.app.description, doc.graph)?;
        info!(orchestration_id = %session.id, "导入编排 DSL");
        Ok(session)
    }

    /// 列出全部编排会话摘要。
    pub async fn list(&self, active_workspace: &Path) -> Result<Vec<SessionSummary>, String> {
        self.store(active_workspace).list_sessions()
    }

    /// 列出当前工作区已发布编排（`OrchestrationRun` 工具发现/前端调用面板用）。
    pub async fn list_published(
        &self,
        active_workspace: &Path,
    ) -> Result<Vec<SessionSummary>, String> {
        Ok(self
            .list(active_workspace)
            .await?
            .into_iter()
            .filter(|s| s.publish.is_some())
            .collect())
    }

    /// 读取编排会话全量（跨工作区定位）。
    pub async fn get(&self, id: &str) -> Result<OrchestrationSession, String> {
        self.load_with_store(id)
            .await?
            .map(|(session, _)| session)
            .ok_or_else(|| format!("未知编排会话: {id}"))
    }

    /// 跨工作区定位编排会话，返回（会话, 其所在编排根目录的 store）。
    async fn load_with_store(
        &self,
        id: &str,
    ) -> Result<Option<(OrchestrationSession, OrchestrationStore)>, String> {
        // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
        let partition = self.partition();
        let Some(path) = find_session_file(&partition, id) else {
            return Ok(None);
        };
        let session: OrchestrationSession = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取 {} 失败: {e}", path.display()))
            .and_then(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))?;
        let root = path
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "非法会话文件路径".to_string())?;
        Ok(Some((session, OrchestrationStore::with_root(root))))
    }

    /// 更新编排会话元信息（名称/描述，至少提供其一）。
    pub async fn rename(
        &self,
        id: &str,
        name: Option<String>,
        description: Option<String>,
    ) -> Result<OrchestrationSession, String> {
        let Some((mut session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if let Some(name) = name {
            if name.trim().is_empty() {
                return Err("编排名称不能为空".to_string());
            }
            session.name = name;
        }
        if let Some(description) = description {
            // None 视为清除描述；空串归一为 None（避免残留空白）。
            session.description = Some(description.trim())
                .filter(|d| !d.is_empty())
                .map(String::from);
        }
        session.updated_at = Utc::now().to_rfc3339();
        store.save_session(&session)?;
        Ok(session)
    }

    /// 删除编排会话（JSON + 独立工作空间递归删除；运行中先取消）。
    pub async fn delete(&self, id: &str) -> Result<(), String> {
        let Some((_, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if let Some(executor) = self.running.write().await.remove(id) {
            executor.cancel();
        }
        self.broadcast.write().await.remove(id);
        store.remove_session(id)?;
        info!(orchestration_id = %id, "删除编排会话");
        Ok(())
    }

    /// 更新编排图（节点位置/配置/增删），执行前校验：
    /// - 节点 id 唯一。
    /// - 边引用的 source/target 均存在。
    /// - 环检测（back 边豁免）。
    pub async fn update_graph(
        &self,
        id: &str,
        graph: OrchestrationGraph,
    ) -> Result<OrchestrationSession, String> {
        let Some((mut session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排执行中，不能更新图".to_string());
        }
        validate_graph(&graph)?;

        session.graph = graph;
        session.updated_at = Utc::now().to_rfc3339();
        store.save_session(&session)?;
        Ok(session)
    }

    // ---- 发布与调用（对齐 Dify draft/published 语义） ----

    /// 发布当前 draft 图为不可变版本：图校验 → 提取输入模式 → 快照落盘
    /// （`<sessionId>/published.json`）→ 更新 session.publish。
    ///
    /// - draft 图发布后继续可编辑；invoke 一律运行发布快照，再次 publish
    ///   才生效新版本（版本号会话内单调 +1）；
    /// - 发布要求图中存在 Start 节点（调用入口，对齐 Dify 发布前置校验）。
    pub async fn publish(&self, id: &str, note: Option<String>) -> Result<PublishInfo, String> {
        let Some((mut session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排正在执行中，不能发布".to_string());
        }
        validate_graph(&session.graph)?;
        if !session
            .graph
            .nodes
            .iter()
            .any(|n| n.node_type == NodeType::Start)
        {
            return Err("发布失败：图中缺少 Start 节点".to_string());
        }

        let info = PublishInfo {
            version: session.publish.as_ref().map_or(1, |p| p.version + 1),
            published_at: Utc::now().to_rfc3339(),
            input_schema: extract_input_schema(&session.graph),
            note,
        };
        let snapshot = PublishedSnapshot {
            publish: info.clone(),
            graph: session.graph.clone(),
        };
        store.save_published(id, &snapshot)?;
        // 版本历史副本（versions/<v>.json，保留最近 20 版；误发布可回滚）。
        store.save_version(id, &snapshot)?;
        session.publish = Some(info.clone());
        session.updated_at = Utc::now().to_rfc3339();
        store.save_session(&session)?;
        info!(orchestration_id = %id, version = info.version, "发布编排");
        Ok(info)
    }

    /// 版本历史列表（version 倒序；版本历史抽屉用）。
    pub async fn list_versions(&self, id: &str) -> Result<Vec<VersionSummary>, String> {
        let Some((_, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        Ok(store.list_versions(id))
    }

    /// 读取指定版本快照（含图；只读查看用）。
    pub async fn get_version(&self, id: &str, version: u32) -> Result<PublishedSnapshot, String> {
        let Some((_, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        store
            .load_version(id, version)?
            .ok_or_else(|| format!("版本不存在: v{version}"))
    }

    /// 回滚：将历史版本图写回 draft（对齐 Dify「回滚 = 历史版本覆盖 draft」
    /// 语义；published 指针不动，需重新发布才会改变调用行为）。
    pub async fn rollback_to_version(&self, id: &str, version: u32) -> Result<(), String> {
        let Some((mut session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排正在执行中，不能回滚".to_string());
        }
        let snapshot = store
            .load_version(id, version)?
            .ok_or_else(|| format!("版本不存在: v{version}"))?;
        session.graph = snapshot.graph;
        session.updated_at = Utc::now().to_rfc3339();
        store.save_session(&session)?;
        info!(orchestration_id = %id, version, "回滚编排草图到历史版本");
        Ok(())
    }

    /// 读取发布信息（未发布返回 None；列表徽标/调用面板用）。
    pub async fn publish_info(&self, id: &str) -> Result<Option<PublishInfo>, String> {
        Ok(self.get(id).await?.publish)
    }

    /// 调用已发布编排（blocking wait）：运行发布快照图并等待终态。
    ///
    /// 对齐 Dify workflow run 的 blocking 模式：入参经 Start 节点变量声明
    /// 校验（required/类型/图像路径），执行/调度/落盘均以快照图为准
    /// （draft 编辑不影响已发布版本），run 落历史可回放。
    /// 入参为 `{ "<var>": value }`（text 为字符串，image 为本地路径或路径数组）。
    pub async fn invoke(
        self: &Arc<Self>,
        id: &str,
        inputs: serde_json::Value,
    ) -> Result<RunState, String> {
        let Some((session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排正在执行中".to_string());
        }
        let Some(snapshot) = store.load_published(id)? else {
            return Err("编排尚未发布，请先发布后再调用".to_string());
        };
        // 自动入参注入：带 target 的发布变量按 invoke inputs 覆盖式写入快照图
        // config（未提供不动图；image/text 校验失败 run 启动前整体拒绝）。
        let graph = inject_auto_inputs(&snapshot.graph, &snapshot.publish.input_schema, &inputs)?;

        // 快照执行：force_rerun 全量重跑（快照图可能与 draft 有差异，不复用缓存）。
        let executor = Arc::new(
            GraphExecutor::new(
                session,
                store,
                Arc::clone(self),
                self.broadcast_channel(id).await,
            )
            .with_start_inputs(inputs)
            .with_graph_override(graph),
        );
        self.running
            .write()
            .await
            .insert(id.to_string(), Arc::clone(&executor));
        let result = executor.run_to_node(None, true).await;

        // 收尾：注销执行器 + 清理本 run 节点会话缓存（与 run 相同语义）。
        self.running.write().await.remove(id);
        let run_suffix = format!("|{}", executor.run_id());
        self.node_chat_sessions
            .lock()
            .await
            .retain(|k, _| !k.ends_with(&run_suffix));

        result?;
        let state = executor.run_state.lock().await.clone();
        Ok(state)
    }

    // ---- 执行调度 ----

    /// 运行编排（后台 tokio task）：跑到目标节点或整图完成。
    ///
    /// - `target_node_id`：None 跑完整图（run-to-here 传入目标节点 id）。
    /// - `force_rerun`：true 全量重跑；false 增量（复用 Completed 节点缓存）。
    /// - `inputs`：运行入参（`{ "<var>": value }`；text 为字符串，image 为
    ///   本地路径或路径数组），经 Start 节点变量声明校验后注入变量池
    ///   （对齐 Dify run inputs）。
    pub async fn run(
        self: &Arc<Self>,
        id: &str,
        target_node_id: Option<String>,
        force_rerun: bool,
        inputs: serde_json::Value,
    ) -> Result<(), String> {
        let Some((session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排正在执行中".to_string());
        }

        let executor = Arc::new(
            GraphExecutor::new(
                session,
                store,
                Arc::clone(self),
                self.broadcast_channel(id).await,
            )
            .with_start_inputs(inputs),
        );

        // 注册运行中执行器（供 stop 取消），后台驱动执行循环。
        self.running
            .write()
            .await
            .insert(id.to_string(), Arc::clone(&executor));
        let orchestration_id = id.to_string();
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let result = executor.run_to_node(target_node_id, force_rerun).await;
            // 本 run 的节点会话缓存清理：上下文按 run 隔离，不跨运行累积。
            let run_suffix = format!("|{}", executor.run_id());
            service
                .node_chat_sessions
                .lock()
                .await
                .retain(|k, _| !k.ends_with(&run_suffix));
            if let Err(e) = result {
                warn!(orchestration_id = %orchestration_id, error = %e, "编排执行失败");
                // executor 内部已持久化 Failed 态；此处兜底修正遗漏的 Running。
                if let Ok(Some((mut session, store))) =
                    service.load_with_store(&orchestration_id).await
                {
                    if session.status == SessionStatus::Running {
                        session.status = SessionStatus::Failed;
                        let _ = store.save_session(&session);
                    }
                }
            }
            service.running.write().await.remove(&orchestration_id);
        });
        Ok(())
    }

    /// 提交 HITL 表单并续跑（对齐 Dify human_input 提交回调）。
    ///
    /// - 校验：run 存在且指定节点处于 `AwaitingInput`；required 字段必填、
    ///   Select 字段值在候选选项内；
    /// - 回填：节点输出写为 `{ fields: values, __matched_port: "submitted" }` 并
    ///   置 Completed（journal 落 `HumanInputSubmitted` 到暂停 run 目录）；
    /// - 续跑：以暂停 run 的入参 + graph.json 快照 override 触发增量 run
    ///   （Completed 缓存级联命中，从 human_input 下游开始真正执行）。
    pub async fn submit_human_input(
        self: &Arc<Self>,
        id: &str,
        run_id: &str,
        node_id: &str,
        values: serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        let Some((session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排正在执行中".to_string());
        }
        let mut state = store
            .load_run_state(id, run_id)?
            .ok_or_else(|| format!("运行 {run_id} 不存在"))?;
        if state.node_status.get(node_id) != Some(&NodeStatus::AwaitingInput) {
            return Err(format!("节点 {node_id} 不在等待输入状态"));
        }

        // 表单定义以 run 目录图快照为准（draft/invoke 一致），校验提交值。
        let graph = store
            .load_run_graph(id, run_id)?
            .ok_or_else(|| format!("运行 {run_id} 缺少图快照"))?;
        let node = graph
            .nodes
            .iter()
            .find(|n| n.id == node_id)
            .ok_or_else(|| format!("节点 {node_id} 不在运行图中"))?;
        if node.node_type != NodeType::HumanInput {
            return Err(format!("节点 {node_id} 不是人工输入节点"));
        }
        let config: HumanInputConfig = node
            .config
            .as_ref()
            .and_then(|c| serde_json::from_value(c.clone()).ok())
            .unwrap_or_default();
        for field in &config.fields {
            let value = values.get(&field.key);
            let missing = value.is_none()
                || matches!(value, Some(Value::Null))
                || matches!(value, Some(Value::String(s)) if s.trim().is_empty());
            if field.required && missing {
                return Err(format!("字段「{}」必填", field.label));
            }
            if matches!(field.field_type, HumanFieldType::Select) {
                if let Some(v) = value.and_then(Value::as_str) {
                    if !field.options.is_empty() && !field.options.iter().any(|o| o == v) {
                        return Err(format!("字段「{}」的值不在候选选项内", field.label));
                    }
                }
            }
        }

        // 回填节点输出 + 置 Completed（写缓存版本，播种后级联命中直通下游）。
        store.append_journal(
            id,
            run_id,
            &RunJournalEvent::HumanInputSubmitted {
                node_id: node_id.to_string(),
                ts: Utc::now().to_rfc3339(),
                values: values.clone(),
            },
        )?;
        state
            .node_status
            .insert(node_id.to_string(), NodeStatus::Completed);
        state.node_outputs.insert(
            node_id.to_string(),
            serde_json::json!({ "fields": values, "__matched_port": "submitted" }),
        );
        state
            .cache_versions
            .insert(node_id.to_string(), uuid::Uuid::new_v4().to_string());

        // 增量续跑：沿用暂停 run 的入参（播种比对通过）+ run 图快照 override。
        // 旧 run 的 start_inputs 可能为 None（历史遗留），回填前规范化为 Some，
        // 否则播种比对 None != Some({}) 会丢弃缓存导致 human_input 重跑再暂停。
        let inputs = state
            .start_inputs
            .clone()
            .unwrap_or_else(|| serde_json::json!({}));
        state.start_inputs = Some(inputs.clone());
        store.save_run_state(id, run_id, &state)?;
        let executor = Arc::new(
            GraphExecutor::new(
                session,
                store,
                Arc::clone(self),
                self.broadcast_channel(id).await,
            )
            .with_start_inputs(inputs)
            .with_graph_override(graph),
        );
        self.running
            .write()
            .await
            .insert(id.to_string(), Arc::clone(&executor));
        let orchestration_id = id.to_string();
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let result = executor.run_to_node(None, false).await;
            let run_suffix = format!("|{}", executor.run_id());
            service
                .node_chat_sessions
                .lock()
                .await
                .retain(|k, _| !k.ends_with(&run_suffix));
            if let Err(e) = result {
                warn!(orchestration_id = %orchestration_id, error = %e, "HITL 续跑失败");
                if let Ok(Some((mut session, store))) =
                    service.load_with_store(&orchestration_id).await
                {
                    if session.status == SessionStatus::Running {
                        session.status = SessionStatus::Failed;
                        let _ = store.save_session(&session);
                    }
                }
            }
            service.running.write().await.remove(&orchestration_id);
        });
        Ok(())
    }

    /// 停止运行中的编排（取消标记，wave 间与节点执行前生效）。
    pub async fn stop(&self, id: &str) -> Result<(), String> {
        let map = self.running.read().await;
        match map.get(id) {
            Some(executor) => {
                executor.cancel();
                Ok(())
            }
            None => Err(format!("编排 {id} 未在执行")),
        }
    }

    /// 单节点试运行（单步调试，对齐 Dify single-node test-run）。
    ///
    /// - dry_run 执行器：不落 run 历史/会话状态、不广播 WS 事件；
    /// - 上游变量自动回填最近一次 run 的节点输出（模板 `{{#node.var#}}` 引用
    ///   与入边端口均从池解析），`inputs` 显式覆盖（键 = target_port/字段名）；
    /// - 返回节点完整输出；失败（含重试耗尽/default-value 之后的上抛）返回 Err。
    pub async fn test_run_node(
        self: &Arc<Self>,
        id: &str,
        node_id: &str,
        inputs: HashMap<String, Value>,
    ) -> Result<Value, String> {
        let Some((session, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        if session.status == SessionStatus::Running {
            return Err("编排正在执行中，不能试运行节点".to_string());
        }
        if !session.graph.nodes.iter().any(|n| n.id == node_id) {
            return Err(format!("未知节点: {node_id}"));
        }

        // 变量池：最近一次 run 的节点输出（模板引用/入边回填数据源）。
        let pool: HashMap<String, Value> = match store.latest_run_id(id) {
            Some(run_id) => store
                .load_run_state(id, &run_id)?
                .map(|s| s.node_outputs)
                .unwrap_or_default(),
            None => HashMap::new(),
        };

        // Start 节点试运行：inputs 语义对齐 run（键 = 变量名，image 传路径），
        // 直接作为运行入参注入（Start 无入边，input_data 恒空）。
        let is_start = session
            .graph
            .nodes
            .iter()
            .any(|n| n.id == node_id && n.node_type == NodeType::Start);
        let start_inputs = if is_start {
            serde_json::to_value(&inputs).unwrap_or(Value::Null)
        } else {
            Value::Null
        };

        let executor = GraphExecutor::new(
            session.clone(),
            store,
            Arc::clone(self),
            self.broadcast_channel(id).await,
        )
        .with_dry_run()
        .with_start_inputs(start_inputs);
        {
            let mut run_state = executor.run_state.lock().await;
            run_state.node_outputs = pool.clone();
            // 命名空间虚拟节点：试运行同样可引用 env/conversation（取当前定义/会话值）。
            super::executor::inject_named_spaces(
                &mut run_state.node_outputs,
                &session.graph,
                &session.conversation_variables,
            );
        }

        // 输入合成：入边端口从变量池回填，显式 inputs 覆盖（键 = target_port）。
        let mut input_data = serde_json::Map::new();
        for edge in session
            .graph
            .edges
            .iter()
            .filter(|e| e.target == node_id && !e.is_back_edge.unwrap_or(false))
        {
            let key = edge
                .target_port
                .clone()
                .unwrap_or_else(|| edge.source.clone());
            let Some(upstream) = pool.get(&edge.source) else {
                continue;
            };
            let value = match &edge.source_port {
                Some(port) => upstream
                    .get(port)
                    .cloned()
                    .unwrap_or_else(|| upstream.clone()),
                None => upstream.clone(),
            };
            if !value.is_null() {
                input_data.insert(key, value);
            }
        }
        for (k, v) in inputs {
            input_data.insert(k, v);
        }

        let (nid, result) = executor
            .execute_node(node_id.to_string(), Value::Object(input_data))
            .await;
        debug_assert_eq!(nid, node_id);
        // 试运行节点会话缓存清理（run_id 维度，与正常 run 收尾一致）。
        let run_suffix = format!("|{}", executor.run_id());
        self.node_chat_sessions
            .lock()
            .await
            .retain(|k, _| !k.ends_with(&run_suffix));
        result
    }

    // ---- 运行历史 ----

    /// 运行摘要列表（按开始时间倒序，来自各 run 的 state.json）。
    pub async fn list_runs(&self, id: &str) -> Result<Vec<RunSummary>, String> {
        let Some((_, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        Ok(store.list_runs(id))
    }

    /// 运行详情：终态运行态 + journal 回放。
    pub async fn run_detail(&self, id: &str, run_id: &str) -> Result<RunDetail, String> {
        let Some((_, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        let state = store
            .load_run_state(id, run_id)?
            .ok_or_else(|| format!("未知运行: {run_id}"))?;
        let journal = store.read_journal(id, run_id)?;
        Ok(RunDetail { state, journal })
    }

    /// 当前运行态（执行中取内存实时值；否则取最近一次 run 的终态；无历史返回 None）。
    pub async fn current_run_state(&self, id: &str) -> Result<Option<RunState>, String> {
        // 读锁仅在 let 语句内存活（取 Arc 快照），await 内部锁前结束其作用域。
        let executor = self.running.read().await.get(id).cloned();
        if let Some(executor) = executor {
            return Ok(Some(executor.run_state.lock().await.clone()));
        }
        let Some((_, store)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        match store.latest_run_id(id) {
            Some(run_id) => store.load_run_state(id, &run_id),
            None => Ok(None),
        }
    }

    /// 清空节点会话：移除节点聊天缓存并删除底层聊天会话（下轮运行重开全新上下文）。
    pub async fn clear_node_chat(&self, id: &str, node_id: &str) -> Result<(), String> {
        if self.running.read().await.contains_key(id) {
            return Err("编排执行中，不能清空节点会话".to_string());
        }
        let Some((session, _)) = self.load_with_store(id).await? else {
            return Err(format!("未知编排会话: {id}"));
        };
        // 缓存键 = `workspace|node_id|run_id`：按 workspace+node 前缀匹配所有 run。
        let prefix = format!("{}|{}|", session.workspace_path, node_id);
        let removed = {
            let mut cache = self.node_chat_sessions.lock().await;
            let stale: Vec<String> = cache
                .keys()
                .filter(|k| k.starts_with(&prefix))
                .cloned()
                .collect();
            stale
                .iter()
                .filter_map(|k| cache.remove(k))
                .collect::<Vec<String>>()
        };
        for chat_id in removed {
            if let Err(e) = self.sessions.delete_session(&chat_id).await {
                warn!(chat_id = %chat_id, error = %e, "删除节点聊天会话失败");
            }
        }
        info!(orchestration_id = %id, node_id = %node_id, "清空节点会话");
        Ok(())
    }

    // ---- 节点 LLM 环境（executor.env 注入点） ----

    /// 节点 LLM 调用：复用 `SessionService` 会话装配执行一轮，返回文本与用量。
    ///
    /// - 节点会话缓存键 = `workspace|node_id|run_id`：同一 run 内（Loop 迭代/重试）
    ///   复用上下文，跨 run 隔离（`run` 收尾清理，结果可复现）。
    /// - 配置透传：model/温度/max_tokens/工具白名单经引擎运行时覆盖生效。
    /// - 工具面：Agent 节点 `tools=None` 时为默认面（全量减编排域高危工具），
    ///   `Some(list)` 为显式白名单；语义路由/Loop 判定传 `Some(vec![])` 全禁。
    /// - 超时：节点级（`NodeLlmRequest.timeout`），超时即取消整图（fail-fast）。
    /// - 取消：`cancel` 令牌直达引擎 `cancel_turn`，协作中断进行中的模型/工具调用。
    /// - 结构化输出：`output_contract`（LLM 节点，prompt 契约指令）追加到有效
    ///   系统提示词末尾；`output_tool`（Agent 节点，工具化路径）注册合成工具
    ///   `SubmitOutput` 并捕获其调用参数。返回第三元为捕获的 payload。
    pub async fn run_node_llm(
        &self,
        req: NodeLlmRequest,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(String, UsageStats, Option<Value>), String> {
        let timeout = req.timeout();
        let cache_key = format!("{}|{}|{}", req.workspace.display(), req.node_id, req.run_id);
        // 先查缓存（独立作用域避免守卫跨 await）。
        let cached = self
            .node_chat_sessions
            .lock()
            .await
            .get(&cache_key)
            .cloned();
        let chat_id = if let Some(existing) = cached {
            existing
        } else {
            // 未命中：无锁创建会话，再回填（并发时先插入者胜出）。
            let info = self
                .sessions
                .create_session(req.workspace.to_str(), "orchestration")
                .await?;
            let mut cache = self.node_chat_sessions.lock().await;
            cache.entry(cache_key).or_insert(info.id.clone()).clone()
        };

        // 系统提示词解析：显式 system_prompt > agent 绑定 > 默认；
        // 结构化输出契约（声明输出非空时）追加到有效系统提示词末尾。
        let mut agent_prompt = if let Some(sp) = req.system_prompt {
            Some(sp)
        } else if let Some(agent_type) = &req.agent_id {
            self.agents
                .get(agent_type)
                .map(|def| compile_system_prompt(&def))
        } else {
            None
        };
        if let Some(contract) = req.output_contract {
            agent_prompt = Some(match agent_prompt {
                Some(mut p) => {
                    p.push_str("\n\n");
                    p.push_str(&contract);
                    p
                }
                None => contract,
            });
        }

        let turn = OrchestrationTurnRequest {
            text: req.prompt,
            model: req.model_id,
            agent_prompt,
            temperature: req.temperature,
            max_tokens: req.max_tokens.map(|n| n.max(0) as u32),
            tool_allowlist: req.tools,
            mcp_servers: req.mcp_servers,
            skills: req.skills,
            tool_events: req.tool_events,
            delta_events: req.delta_events,
            images: req.images,
            output_tool: req.output_tool,
        };
        let fut = self.sessions.run_for_orchestration(&chat_id, turn, cancel);
        let (text, usage, output_payload) =
            tokio::time::timeout(timeout, fut).await.map_err(|_| {
                // 超时 fail-fast：取消整图，避免引擎回合后台悬挂。
                cancel.cancel();
                format!("节点 LLM 调用超时（{}ms）", timeout.as_millis())
            })??;

        Ok((
            text,
            UsageStats {
                prompt_tokens: usage.input_tokens,
                completion_tokens: usage.output_tokens,
                total_tokens: usage.input_tokens + usage.output_tokens,
            },
            output_payload,
        ))
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
