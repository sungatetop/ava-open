//! 团队协作工具（leader / teammate）。
//!
//! `TeammateTool`：leader 派生一个队友智能体（确定性身份 `agentName@teamName`）。
//! `TeamStatusTool`：查询队友状态 / 等待队友空闲。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use crate::tools::ToolMetadata;

use crate::agents::bus::MessageBus;
use crate::agents::host::{SubAgentHost, SubAgentOptions};
use crate::agents::message::native_result;
use crate::agents::registry::{format_agent_id, sanitize_agent_name, AgentRegistry, AgentStatus};

/// TeammateTool — 派生队友（常驻多轮）。
pub struct TeammateTool {
    host: Arc<dyn SubAgentHost>,
    registry: Arc<AgentRegistry>,
    bus: Arc<MessageBus>,
    team_name: String,
}

impl TeammateTool {
    pub fn new(
        host: Arc<dyn SubAgentHost>,
        registry: Arc<AgentRegistry>,
        bus: Arc<MessageBus>,
        team_name: impl Into<String>,
    ) -> Self {
        Self { host, registry, bus, team_name: team_name.into() }
    }

    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let name = arguments.get("name").and_then(Value::as_str).ok_or("Teammate: missing name")?;
        let prompt = arguments.get("prompt").and_then(Value::as_str).ok_or("Teammate: missing prompt")?;
        let agent_type = arguments.get("agentType").and_then(Value::as_str).map(std::string::ToString::to_string);
        let structured = arguments.get("structuredOutput").and_then(Value::as_bool).unwrap_or(false);

        // 团队派生 span（智能体协作链路：session.turn → team.spawn → invoke_agent）。
        let _spawn_span = tracing::info_span!(
            "team.spawn",
            agent.team = %self.team_name,
            agent.name = %name,
            agent.type = %agent_type.clone().unwrap_or_else(|| "general-purpose".to_string()),
        )
        .entered();

        // 配额/深度检查。
        // 深度默认 1（teammate 由 leader 派生，位于根之下第一层）。
        if self.registry.exceeds_spawn_depth_limit(1) {
            return Err("Teammate: spawn depth limit reached".to_string());
        }

        let clean_name = sanitize_agent_name(name);
        let agent_id = format_agent_id(&clean_name, &self.team_name);
        // 重名防护：确定性身份 `name@team` 已存在且仍活跃（Running/Idle）时拒绝，
        // 避免覆盖注册表条目导致旧常驻循环变僵尸（状态互相覆盖、句柄丢失无法取消）。
        // 终态（Done/Failed/Cancelled）实例的循环已退出，允许重名重建。
        if let Some(existing) = self.registry.get(&agent_id) {
            if matches!(existing.status, AgentStatus::Running | AgentStatus::Idle) {
                return Err(format!(
                    "Teammate: `{clean_name}` already exists in team `{team}` (status {:?}); \
                     choose another name or cancel the existing one first",
                    existing.status,
                    team = self.team_name,
                ));
            }
        }
        let prompt = prompt.to_string();
        let default_type = "general-purpose".to_string();
        let agent_type_str = agent_type.clone().unwrap_or(default_type);
        // 注册队友实例。
        let handle = self.registry.register(
            &agent_id,
            &agent_type_str,
            Some(self.team_name.clone()),
            None,
        );

        let host = Arc::clone(&self.host);
        let registry = Arc::clone(&self.registry);
        let bus = Arc::clone(&self.bus);
        let agent_id_for_closure = agent_id.clone();
        let mut cancelled = handle.cancelled();
        // 常驻多轮循环：首轮跑初始 prompt → 进入 Idle → 监听 inbox 新消息与取消，
        // 收到消息再触发新 turn。
        tokio::spawn(async move {
            let mut inbox_rx = bus.activity();
            let mut current_prompt = prompt.to_string();
            loop {
                let opts = SubAgentOptions {
                    agent_type: agent_type.clone(),
                    structured_output: structured,
                    team_name: Some(agent_id_for_closure.split('@').next_back().unwrap_or("").to_string()),
                    ..Default::default()
                };
                registry.set_status(&agent_id_for_closure, AgentStatus::Running, None);
                let result = tokio::select! {
                    r = host.run_simple(&current_prompt, opts) => r,
                    _ = cancelled.changed() => {
                        registry.set_status(&agent_id_for_closure, AgentStatus::Cancelled, None);
                        return;
                    }
                };
                match result {
                    Ok(r) if r.kind != "dead" => {
                        registry.set_status(&agent_id_for_closure, AgentStatus::Idle, None);
                    }
                    Ok(r) => {
                        registry.set_status(&agent_id_for_closure, AgentStatus::Failed, Some(r.output));
                        return;
                    }
                    Err(e) => {
                        registry.set_status(&agent_id_for_closure, AgentStatus::Failed, Some(e));
                        return;
                    }
                }
                // 进入 Idle：等待新消息或取消。收到消息则消费并触发新 turn。
                // 内层循环：无关邮箱活动（其他邮箱收到消息）唤醒但本邮箱无未读时，
                // 继续等待而不重跑旧 prompt（`continue` 若落在外层循环会触发一次多余 turn）。
                let next = loop {
                    tokio::select! {
                        _ = cancelled.changed() => {
                            registry.set_status(&agent_id_for_closure, AgentStatus::Cancelled, None);
                            return;
                        }
                        _ = inbox_rx.changed() => {
                            // 消费本队友邮箱中的未读消息。
                            let items = bus.poll(&agent_id_for_closure);
                            if items.is_empty() {
                                continue;
                            }
                            // 消费即 resolve：未 resolve 的消息会永久保持 pending，
                            // 之后任意邮箱活动都会唤醒本队友并重放全部旧消息（重放循环）。
                            for item in &items {
                                let _ = bus.resolve(&item.id, "consumed");
                            }
                            break items
                                .iter()
                                .map(|i| format!("[{}] {}", i.from, i.body))
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    }
                };
                current_prompt = next;
            }
        });

        Ok(json!({ "agent_id": agent_id }))
    }
}

impl AgentTool for TeammateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Teammate".into(),
            description: Some(
                "Spawn a teammate agent in the current team. Teammates have a deterministic \
                 identity (agentName@teamName) and run as isolated agents. Returns the teammate \
                 agent_id; poll TeamStatus to retrieve state."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Teammate name (no @ allowed)." },
                    "prompt": { "type": "string", "description": "Self-contained instruction for the teammate." },
                    "agentType": { "type": "string", "description": "Optional agent definition type." },
                    "structuredOutput": { "type": "boolean" }
                },
                "required": ["name", "prompt"]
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// TeamStatusTool — 查询队友状态 / 等待空闲。
pub struct TeamStatusTool {
    registry: Arc<AgentRegistry>,
    team_name: String,
}

impl TeamStatusTool {
    pub fn new(registry: Arc<AgentRegistry>, team_name: impl Into<String>) -> Self {
        Self { registry, team_name: team_name.into() }
    }

    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let wait = arguments.get("waitForIdle").and_then(Value::as_bool).unwrap_or(false);
        let timeout_ms = arguments.get("timeoutMs").and_then(Value::as_u64);
        if wait {
            // 事件驱动等待：订阅状态总线，任一队友状态变化即唤醒，
            // 取代 100ms 轮询。可选 `timeoutMs` 超时（默认 60s）。
            let mut status_rx = self.registry.status_changed();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms.unwrap_or(60_000));
            loop {
                if !self.registry.has_active_teammates(&self.team_name) {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                let _ = tokio::time::timeout_at(deadline, status_rx.changed()).await;
            }
        }
        let teammates = self.registry.teammates_of(&self.team_name);
        let list: Vec<Value> = teammates
            .iter()
            .map(|t| json!({ "agent_id": t.agent_id, "agent_type": t.agent_type, "status": t.status, "error": t.error }))
            .collect();
        Ok(json!({ "teammates": list }))
    }
}

impl AgentTool for TeamStatusTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "TeamStatus".into(),
            description: Some(
                "Query the status of teammates in the current team, or wait until all teammates \
                 become idle. Returns the list of teammate agents and their statuses."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "waitForIdle": { "type": "boolean", "description": "If true, block until all teammates are idle." },
                    "timeoutMs": { "type": "integer", "description": "Optional wait timeout in ms (default 60000)." }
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}