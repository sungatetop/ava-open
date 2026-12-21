//! DelegateTaskTool — 任务委派（单次单 Agent）。
//!
//! 单次调用只派发一个子 Agent；
//! 并行由调用方在同一轮工具批次发多次 SpawnAgent 实现（Harness 默认并行执行批次）。
//! 并发配额与深度限制统一由宿主层（`SubAgentHost` 实现）在
//! `run` 入口预留/校验，工具层不再重复预留（避免同一子任务占用双份槽位）；工具层仅
//! 注册可中止句柄并做深度预检。子 Agent 失败时整次调用报错（结果信封与
//! `DelegateToExpert` 同构：顶层 `output` / `agentId` / usage 字段）。
//! 归并了原 `task` / `swarm` 两个工具：`subagentType` / `maxTokens` 继承自 task。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查 + 执行中经
//! `SubAgentOptions::cancel` 向宿主级联父令牌（会话停止即中止子 run），执行体
//! 收口为 `run_delegate` 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::agents::{AgentCatalog, AgentRegistry, SubAgentHost, SubAgentOptions};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolPresentation, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// DelegateTaskTool（任务委派）。
pub struct DelegateTaskTool {
    host: Arc<dyn SubAgentHost>,
    /// 智能体注册中心：注入后每个子任务注册可中止句柄
    /// 并做深度预检；并发配额由宿主层统一预留。
    registry: Option<Arc<AgentRegistry>>,
    /// 智能体目录快照：注入后 `definition()` 动态生成 `subagentType` 清单
    /// （`name: when_to_use`），自定义 agent（`.ava/agents/*.md`）随目录自然可见。
    /// 未知类型由宿主 catalog 硬失败兜底。
    catalog: Option<Arc<AgentCatalog>>,
    /// 当前 spawn 深度（根为 0，每嵌套一层 +1）。
    spawn_depth: u32,
    /// 父智能体 id（spawn 树关联）。`None` 表示根。
    parent_id: Option<String>,
}

impl DelegateTaskTool {
    pub fn new(host: Arc<dyn SubAgentHost>) -> Self {
        Self { host, registry: None, catalog: None, spawn_depth: 0, parent_id: None }
    }

    /// 附带智能体注册中心（深度预检 + 可中止句柄；并发配额由宿主层执行）。
    pub fn with_registry(mut self, registry: Arc<AgentRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    /// 附带智能体目录快照（`subagentType` 清单动态化）。
    pub fn with_catalog(mut self, catalog: Arc<AgentCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// 设置当前 spawn 深度。
    pub fn with_spawn_depth(mut self, depth: u32) -> Self {
        self.spawn_depth = depth;
        self
    }

    /// 设置父智能体 id（spawn 树关联）。
    pub fn with_parent_id(mut self, parent_id: impl Into<String>) -> Self {
        self.parent_id = Some(parent_id.into());
        self
    }
}

impl AgentTool for DelegateTaskTool {
    fn definition(&self) -> ToolDefinition {
        // subagentType 清单动态化：注入目录快照时生成 `name: when_to_use` 列表
        // （内置 + 用户/项目自定义 agent）；未注入时退化为通用提示（校验由宿主兜底）。
        let type_doc = match &self.catalog {
            Some(catalog) => {
                let list = catalog
                    .list()
                    .iter()
                    .map(|d| format!("- `{}`: {}", d.agent_type, d.when_to_use))
                    .collect::<Vec<_>>()
                    .join("\n");
                if list.is_empty() {
                    "Use `subagentType` to choose the sub-agent flavor (default general-purpose).".to_string()
                } else {
                    format!(
                        "Use `subagentType` to choose the sub-agent flavor (default general-purpose). \
                         Available types:\n{list}"
                    )
                }
            }
            None => {
                "Use `subagentType` to choose the sub-agent flavor (default general-purpose).".to_string()
            }
        };
        // 目录非空时为 `subagentType` 提供 enum 约束（schema 层拦截未知类型，
        // 宿主 catalog 硬失败仍保留作兜底）。
        let subagent_type_schema = match &self.catalog {
            Some(catalog) if !catalog.is_empty() => json!({
                "type": "string",
                "enum": catalog.list().iter().map(|d| d.agent_type.clone()).collect::<Vec<_>>(),
                "description": "Sub-agent type; controls which tools the sub-agent can use. Pick by the task per the Available types list in this tool's description."
            }),
            _ => json!({
                "type": "string",
                "description": "Sub-agent type from the list in this tool's description; controls which tools the sub-agent can use."
            }),
        };
        ToolDefinition {
            name: "SpawnAgent".into(),
            description: Some(format!(
                "Delegate a task to a sub-agent. Each call spawns exactly one sub-agent; \
                 to run several in parallel, issue multiple SpawnAgent calls in the same \
                 message (same-batch tool calls execute concurrently, bounded by \
                 concurrency). The prompt must be self-contained; the sub-agent runs in \
                 an isolated context and returns its final output.\n\n\
                 {type_doc}"
            )),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Self-contained instruction for the sub-agent." },
                    "subagentType": subagent_type_schema,
                    "maxTokens": { "type": "integer", "description": "Max output tokens for the sub-agent." },
                    "resume_history": { "type": "boolean", "description": "Reuse this sub-agent identity's prior sidechain history (including compaction boundary) as the starting context. Use for similar follow-up tasks where the context of the sub-agent's previous tasks helps; omit for isolated fresh runs." },
                    "agent_key": { "type": "string", "description": "Explicit identity key naming the reusable history namespace. Built-in types are ephemeral (fresh at each spawn); pass `agent_key` (or use a user/project custom agent type) to get a reusable named history." }
                },
                "required": ["prompt"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    /// Available tools 分节一行简介。
    fn prompt_snippet(&self) -> Option<String> {
        Some("Delegate one self-contained task to a sub-agent in an isolated context".into())
    }

    /// 委派生命周期纪律：选型（按任务性质）/ 发起（同批并行）/ 等待（只剩等待就
    /// 结束本轮）/ 收口（收齐再答）。
    fn prompt_guidelines(&self) -> Vec<String> {
        vec![
            "Pick `subagentType` from the task, not from habit: read-only exploration or \
             research across files → `explore`; designing an implementation plan → `plan`; \
             delegated implementation that writes files or runs commands → `worker` (or \
             `general-purpose`); desktop / embedded-browser automation → `computer-use` / \
             `builtin-browser`. Only pick types listed in this tool's description; when \
             truly unsure, `general-purpose` is the safe default."
                .to_string(),
            "Delegate focused, self-contained subtasks (research, a scoped implementation, an \
             analysis, a review) instead of doing everything inline: the sub-agent works in an \
             isolated context and returns only its final output."
                .to_string(),
            "Issue independent SpawnAgent calls together in one message — same-batch calls run \
             concurrently — and keep doing useful work while they run."
                .to_string(),
            "When only waiting for sub-agent results remains, end your turn instead of sleeping \
             or polling; the result arrives on a new turn. Collect every result required for the \
             final answer before reporting back."
                .to_string(),
            "Parallel sub-agents share this workspace: keep their write scopes disjoint, and after \
             collecting results review the combined diff and run the relevant tests yourself — \
             shell commands and code generators can overwrite concurrent edits without conflict \
             detection."
                .to_string(),
            "Write the `prompt` self-contained (file paths, constraints, expected deliverable) \
             since the sub-agent starts from an empty context."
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
        let host = Arc::clone(&self.host);
        let registry = self.registry.clone();
        let spawn_depth = self.spawn_depth;
        let parent_id = self.parent_id.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_delegate(host, registry, spawn_depth, parent_id, arguments, cancel.clone())
                .await
                .map_err(ToolFailure::message)?;
            Ok(value)
        })
    }
}

/// DelegateTaskTool 执行体（错误保持 `String`，由 execute 统一映射）。
///
/// 单次调用只派发一个子 Agent；并行由调用方在同一轮批次发多次 SpawnAgent。
async fn run_delegate(
    host: Arc<dyn SubAgentHost>,
    registry: Option<Arc<AgentRegistry>>,
    spawn_depth: u32,
    parent_id: Option<String>,
    arguments: Value,
    cancel: CancellationToken,
) -> Result<AgentToolResult, String> {
    let prompt = arguments
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or("SpawnAgent: missing 'prompt'")?
        .to_string();
    let opts = SubAgentOptions {
        agent_type: arguments
            .get("subagentType")
            .and_then(Value::as_str)
            .map(std::string::ToString::to_string),
        max_tokens: arguments.get("maxTokens").and_then(Value::as_u64).map(|v| v as u32),
        // 跨 run 复用（R2.6）：resume_history + 身份键透传宿主；无身份时宿主忽略。
        resume_history: arguments.get("resume_history").and_then(Value::as_bool).unwrap_or(false),
        agent_key: arguments.get("agent_key").and_then(Value::as_str).map(String::from),
        // 父 run 取消令牌随调用下发：会话停止经宿主 child_token 级联中止子 run。
        cancel: Some(cancel.clone()),
        ..Default::default()
    };

    // 工具层深度检查：超限立即报错。
    if let Some(registry) = &registry {
        if registry.exceeds_spawn_depth_limit(spawn_depth) {
            return Err(format!("SpawnAgent: spawn depth limit reached (max {spawn_depth})"));
        }
    }

    // 注册中心注入时注册可中止句柄。
    let (agent_id, handle) = match &registry {
        Some(registry) => {
            let (id, handle) = registry.register_child(
                opts.agent_type.as_deref().unwrap_or("general-purpose"),
                parent_id.as_deref(),
            );
            registry.set_status(&id, ava_harness::agents::AgentStatus::Running, None);
            (Some(id), Some(handle))
        }
        None => (None, None),
    };

    // 并发配额由宿主层统一预留（宿主 run_inner 内 RAII SpawnReservation），
    // 工具层不重复预留：否则同一子任务占用双份槽位，且超限错误会被静默吞掉。
    let mut cancelled = handle.as_ref().map(ava_harness::agents::AgentHandle::cancelled);
    let result = if let Some(cancelled) = cancelled.as_mut() {
        tokio::select! {
            r = host.run_simple(&prompt, opts) => r,
            _ = cancelled.changed() => {
                if let (Some(registry), Some(id)) = (&registry, &agent_id) {
                    registry.set_status(id, ava_harness::agents::AgentStatus::Cancelled, None);
                }
                return Ok(finalize(json!({ "cancelled": true })));
            }
        }
    } else {
        host.run_simple(&prompt, opts).await
    };

    match result {
        Ok(r) if r.kind != "dead" => {
            if let (Some(registry), Some(id)) = (&registry, &agent_id) {
                // 父级取消触发的提前收尾不计 Done（子 run 被中止，输出不完整）。
                let status = if cancel.is_cancelled() {
                    ava_harness::agents::AgentStatus::Cancelled
                } else {
                    ava_harness::agents::AgentStatus::Done
                };
                registry.set_status(id, status, None);
            }
            // 用量回传（P1-2）：主会话归集 input/output/cost 到 TurnEnd 预算统计；
            // 对模型可见（诚实披露子任务开销）。顶层信封与 `DelegateToExpert` 同构。
            // presentation 声明（S7）：委派完成 + 用量归集自带宣告，宿主按声明
            // 广播 `subagent_done` / 归集用量，不再按工具名派生。
            let declarations = vec![
                ToolPresentation::SubagentDone {
                    label: "SpawnAgent".into(),
                    result: r.output.clone(),
                    agent_id: r.agent_id.clone(),
                },
                ToolPresentation::SubagentUsage {
                    input_tokens: u64::from(r.input_tokens),
                    output_tokens: u64::from(r.output_tokens),
                    cost_usd: r.cost_usd,
                },
            ];
            Ok(finalize(json!({
                "output": r.output,
                "agentId": r.agent_id,
                "inputTokens": r.input_tokens,
                "outputTokens": r.output_tokens,
                "costUsd": r.cost_usd
            }))
            .with_presentation(declarations))
        }
        Ok(r) => {
            if let (Some(registry), Some(id)) = (&registry, &agent_id) {
                registry.set_status(id, ava_harness::agents::AgentStatus::Failed, Some(r.output.clone()));
            }
            Err(r.output)
        }
        Err(e) => {
            if let (Some(registry), Some(id)) = (&registry, &agent_id) {
                registry.set_status(id, ava_harness::agents::AgentStatus::Failed, Some(e.clone()));
            }
            Err(e)
        }
    }
}