//! 广场专家工具 — 搜索 / 新增 / 委托领域专家智能体。
//!
//! 「智能体广场」是持久化的领域专家智能体（peer of main agent），与子 Agent（task）
//! 不同：专家有持久身份（name/role/background/domain/skills/tools），存于业务 DB。
//!
//! 为保持 `ava-toolkit` 的纯工具定位（不依赖 DB / 业务层），专家数据经
//! `ExpertAgentStore` 端口注入（对齐 `SubAgentHost` 模式），由业务层（ava-server 的
//! `AgentManager`）实现。
//!
//! 工具：
//! - `ListExpertAgents`：列出广场专家（可选按来源过滤）。
//! - `SearchExpertAgents`：按关键词搜索广场专家。
//! - `CreateExpertAgent`：新增一个广场专家。
//! - `DelegateToExpert`：把任务委托给指定专家（以专家的系统提示词运行子 Agent）。
//!
//! 原生 [`AgentTool`] 形态（批次 A）：取消为入口检查，执行体收口为 `run_*`
//! 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::agents::{SubAgentHost, SubAgentOptions};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolPresentation, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// 广场专家来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpertSource {
    #[serde(rename = "user")]
    #[default]
    User,
    #[serde(rename = "builtin")]
    BuiltIn,
    #[serde(rename = "project")]
    Project,
}

/// 广场专家 DTO（镜像 ava-server `AgentDef` 的对外字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpertDef {
    pub id: String,
    #[serde(default)]
    pub agent_type: String,
    pub agent_name: String,
    pub agent_role: String,
    pub agent_background: String,
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default)]
    pub source: ExpertSource,
}

/// 新增/更新广场专家的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct ExpertInput {
    pub agent_name: String,
    pub agent_role: String,
    pub agent_background: String,
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub when_to_use: Option<String>,
}

/// 广场专家存储端口 — 由业务层（ava-server `AgentManager`）实现注入。
#[async_trait]
pub trait ExpertAgentStore: Send + Sync {
    /// 列出专家（可选按来源过滤）。
    fn list(&self, source: Option<ExpertSource>) -> Vec<ExpertDef>;
    /// 按 agent_type 取单个专家。
    fn get(&self, agent_type: &str) -> Option<ExpertDef>;
    /// 按关键词搜索专家（匹配 name/role/domain）。
    fn search(&self, query: &str) -> Vec<ExpertDef>;
    /// 新增专家。
    fn create(&self, input: ExpertInput) -> Result<ExpertDef, String>;
}

/// 广场专家工具聚合（绑定到存储端口 + 子 Agent 宿主）。
pub struct ExpertTools {
    store: Arc<dyn ExpertAgentStore>,
    host: Arc<dyn SubAgentHost>,
}

impl ExpertTools {
    pub fn new(store: Arc<dyn ExpertAgentStore>, host: Arc<dyn SubAgentHost>) -> Self {
        Self { store, host }
    }

    /// 聚合所有广场专家工具。
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![
            Arc::new(ListAgentsTool::new(Arc::clone(&self.store))),
            Arc::new(SearchAgentsTool::new(Arc::clone(&self.store))),
            Arc::new(CreateAgentTool::new(Arc::clone(&self.store))),
            Arc::new(DelegateToExpertTool::new(Arc::clone(&self.store), Arc::clone(&self.host))),
        ]
    }
}

/// 编译专家系统提示词（由结构化字段静态段生成，对齐 ava-server `compile_system_prompt`）。
pub fn compile_expert_prompt(def: &ExpertDef) -> String {
    let mut parts = Vec::new();
    if !def.agent_role.trim().is_empty() {
        let mut head = format!("你是{}", def.agent_role.trim());
        if !def.agent_name.trim().is_empty() {
            head.push_str(&format!("，名为{}", def.agent_name.trim()));
        }
        head.push('。');
        parts.push(head);
    }
    if !def.agent_background.trim().is_empty() {
        parts.push(def.agent_background.trim().to_string());
    }
    if !def.traits.is_empty() {
        parts.push(format!("特质：{}", def.traits.join("、")));
    }
    if let Some(domain) = &def.domain {
        if !domain.trim().is_empty() {
            parts.push(format!("领域：{}", domain.trim()));
        }
    }
    if parts.is_empty() {
        "你是一个有用的 AI 助手。".to_string()
    } else {
        parts.join("\n")
    }
}

fn def_to_json(def: &ExpertDef) -> Value {
    json!({
        "id": def.id,
        "agent_type": def.agent_type,
        "agent_name": def.agent_name,
        "agent_role": def.agent_role,
        "agent_background": def.agent_background,
        "traits": def.traits,
        "domain": def.domain,
        "avatar": def.avatar,
        "skills": def.skills,
        "tools": def.tools,
        "when_to_use": def.when_to_use,
        "source": def.source,
    })
}

/// ListExpertAgents — 列出广场专家。
struct ListAgentsTool {
    store: Arc<dyn ExpertAgentStore>,
}

impl ListAgentsTool {
    fn new(store: Arc<dyn ExpertAgentStore>) -> Self {
        Self { store }
    }
}

impl AgentTool for ListAgentsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListExpertAgents".into(),
            description: Some(
                "List the expert agents available in the agent plaza (the market of reusable \
                 role agents). Optionally filter by source (builtin|user|project)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "enum": ["builtin", "user", "project"], "description": "Optional source filter." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = Arc::clone(&self.store);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_list_agents(store.as_ref(), arguments).map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// ListExpertAgents 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_list_agents(store: &dyn ExpertAgentStore, arguments: Value) -> Result<Value, String> {
    let source = arguments.get("source").and_then(Value::as_str).map(|s| match s {
        "builtin" => ExpertSource::BuiltIn,
        "project" => ExpertSource::Project,
        _ => ExpertSource::User,
    });
    let list = store.list(source);
    Ok(json!({ "agents": list.iter().map(def_to_json).collect::<Vec<_>>() }))
}

/// SearchExpertAgents — 搜索广场专家。
struct SearchAgentsTool {
    store: Arc<dyn ExpertAgentStore>,
}

impl SearchAgentsTool {
    fn new(store: Arc<dyn ExpertAgentStore>) -> Self {
        Self { store }
    }
}

impl AgentTool for SearchAgentsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SearchExpertAgents".into(),
            description: Some(
                "Search the expert agents in the agent plaza by keyword (matches name, role, \
                 domain)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search keyword." }
                },
                "required": ["query"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = Arc::clone(&self.store);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value =
                run_search_agents(store.as_ref(), arguments).map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// SearchExpertAgents 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_search_agents(store: &dyn ExpertAgentStore, arguments: Value) -> Result<Value, String> {
    let query = arguments.get("query").and_then(Value::as_str).ok_or("SearchExpertAgents: missing query")?;
    let list = store.search(query);
    Ok(json!({ "agents": list.iter().map(def_to_json).collect::<Vec<_>>() }))
}

/// CreateExpertAgent — 新增广场专家。
struct CreateAgentTool {
    store: Arc<dyn ExpertAgentStore>,
}

impl CreateAgentTool {
    fn new(store: Arc<dyn ExpertAgentStore>) -> Self {
        Self { store }
    }
}

impl AgentTool for CreateAgentTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "CreateExpertAgent".into(),
            description: Some(
                "Create a new expert agent in the agent plaza with a name, role, background, \
                 and optional traits/domain/skills/tools."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "agent_name": { "type": "string", "description": "Display name of the expert." },
                    "agent_role": { "type": "string", "description": "Role title of the expert." },
                    "agent_background": { "type": "string", "description": "Background / expertise description." },
                    "traits": { "type": "array", "items": { "type": "string" } },
                    "domain": { "type": "string" },
                    "skills": { "type": "array", "items": { "type": "string" } },
                    "tools": { "type": "array", "items": { "type": "string" } },
                    "when_to_use": { "type": "string" }
                },
                "required": ["agent_name", "agent_role", "agent_background"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = Arc::clone(&self.store);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_create_agents(store.as_ref(), arguments).map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// CreateExpertAgent 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_create_agents(store: &dyn ExpertAgentStore, arguments: Value) -> Result<Value, String> {
    let input = ExpertInput {
        agent_name: arguments.get("agent_name").and_then(Value::as_str).ok_or("CreateExpertAgent: missing agent_name")?.to_string(),
        agent_role: arguments.get("agent_role").and_then(Value::as_str).ok_or("CreateExpertAgent: missing agent_role")?.to_string(),
        agent_background: arguments.get("agent_background").and_then(Value::as_str).ok_or("CreateExpertAgent: missing agent_background")?.to_string(),
        traits: arguments.get("traits").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default(),
        domain: arguments.get("domain").and_then(Value::as_str).map(String::from),
        avatar: None,
        skills: arguments.get("skills").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default(),
        tools: arguments.get("tools").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default(),
        when_to_use: arguments.get("when_to_use").and_then(Value::as_str).map(String::from),
    };
    let def = store.create(input)?;
    Ok(def_to_json(&def))
}

/// DelegateToExpert — 把任务委托给指定广场专家。
struct DelegateToExpertTool {
    store: Arc<dyn ExpertAgentStore>,
    host: Arc<dyn SubAgentHost>,
}

impl DelegateToExpertTool {
    fn new(store: Arc<dyn ExpertAgentStore>, host: Arc<dyn SubAgentHost>) -> Self {
        Self { store, host }
    }
}

impl AgentTool for DelegateToExpertTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "DelegateToExpert".into(),
            description: Some(
                "Delegate a self-contained task to a named expert agent from the agent plaza, \
                 offloading focused work that matches the expert's domain — research, a scoped \
                 implementation, an analysis, a review — so it does not consume this \
                 conversation's context. The expert runs in an isolated context with its own \
                 system prompt (role/background/domain) and its final output is returned to you \
                 as the tool result; no polling or follow-up is needed."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "agent_type": { "type": "string", "description": "The agent_type (id) of the expert to delegate to." },
                    "task": { "type": "string", "description": "Self-contained task description for the expert." },
                    "structuredOutput": { "type": "boolean" },
                    "resume_history": { "type": "boolean", "description": "Reuse this expert's prior sidechain history (including compaction boundary) as the starting context. Use for similar follow-up tasks where the context of the expert's previous tasks helps; omit for isolated fresh runs." },
                    "agent_key": { "type": "string", "description": "Explicit identity key naming the reusable history namespace; defaults to the expert's agent_type." }
                },
                "required": ["agent_type", "task"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    fn prompt_snippet(&self) -> Option<String> {
        Some("Delegate a task to a named expert agent (isolated context, own role prompt)".into())
    }

    fn prompt_guidelines(&self) -> Vec<String> {
        vec![
            "Offload focused, self-contained subtasks that match an expert's domain — research, \
             a scoped implementation, an analysis, a review — to DelegateToExpert instead of \
             doing them inline: the expert works in its own context and does not consume this \
             conversation's."
                .to_string(),
            "Before delegating, use ListExpertAgents or SearchExpertAgents to find the expert \
             whose domain/when_to_use matches the task; delegate to the best match only."
                .to_string(),
            "DelegateToExpert returns the expert's final output as the tool result; completion \
             is automatic, no polling or follow-up is needed."
                .to_string(),
            "Write the `task` self-contained: include file paths, constraints, and the expected \
             deliverable so the expert does not have to guess."
                .to_string(),
        ]
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = Arc::clone(&self.store);
        let host = Arc::clone(&self.host);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_delegate_expert(store.as_ref(), host, arguments, cancel.clone())
                .await
                .map_err(ToolFailure::message)?;
            Ok(value)
        })
    }
}

/// DelegateToExpert 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_delegate_expert(
    store: &dyn ExpertAgentStore,
    host: Arc<dyn SubAgentHost>,
    arguments: Value,
    cancel: CancellationToken,
) -> Result<AgentToolResult, String> {
    let agent_type = arguments.get("agent_type").and_then(Value::as_str).ok_or("DelegateToExpert: missing agent_type")?;
    let task = arguments.get("task").and_then(Value::as_str).ok_or("DelegateToExpert: missing task")?;
    let structured = arguments.get("structuredOutput").and_then(Value::as_bool).unwrap_or(false);
    let resume_history = arguments.get("resume_history").and_then(Value::as_bool).unwrap_or(false);
    let agent_key = arguments.get("agent_key").and_then(Value::as_str).map(String::from);

    let def = store
        .get(agent_type)
        .ok_or_else(|| format!("unknown expert agent: {agent_type}"))?;
    let system_prompt = compile_expert_prompt(&def);
    // 专家以全量工具运行（可写/可执行），注入其系统提示词。
    let opts = SubAgentOptions {
        agent_type: Some("worker".to_string()),
        system_prompt: Some(system_prompt),
        structured_output: structured,
        // 跨 run 复用（R2.6）：resume_history 透传；身份键缺省取专家 agent_type
        // （非 "worker"），使不同专家各享独立 sidechain 命名空间（R2.2）。
        resume_history,
        agent_key: Some(agent_key.unwrap_or_else(|| def.agent_type.clone())),
        // 父 run 取消令牌随调用下发：会话停止经宿主 child_token 级联中止专家 run。
        cancel: Some(cancel),
        ..Default::default()
    };
    let result = host.run_simple(task, opts).await?;
    if result.kind == "dead" {
        return Err(format!("expert agent failed: {}", result.output));
    }
    // agentId 供主会话历史重载时反查 sidechain transcript（对齐 SpawnAgent 结果契约）。
    // presentation 声明（S7）：委派完成自带宣告，宿主按声明广播 `subagent_done`。
    let mut out = json!({
        "agent": agent_type,
        "output": result.output,
        "structured": result.structured,
    });
    if let Some(id) = &result.agent_id {
        out["agentId"] = json!(id);
    }
    Ok(finalize(out).with_presentation(vec![ToolPresentation::SubagentDone {
        label: "DelegateToExpert".into(),
        result: result.output,
        agent_id: result.agent_id,
    }]))
}