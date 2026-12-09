//! A2A 跨实例委托工具 — `A2aSendMessage`。
//!
//! 让 Ava 主智能体实例在会话循环内，作为 A2A Client 委派任务给**其他独立的
//! Ava 实例**（或其他 A2A Agent）。与进程内子智能体（task/swarm）不同，
//! 本工具通过 A2A 标准协议进行**跨实例**协作。
//!
//! 目标实例**唯一信源**为其持久化的 `instance_id`（UUID，不可重名）：调用方
//! 仅需提供 `instance_id`，工具从注册表解析其 AgentCard URL、发现能力后，再
//! 经官方 `SendMessage` 委派任务并回收结果。`instance_id` 可由 `A2aListInstances`
//! 获取（返回的 `id` 字段），形成「发现 → 委派」闭环。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_a2a::{A2aClient, Message, Task};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::native::finalize;

/// 远程实例注册表：已知 Ava 实例（instance_id → AgentCard URL）。
pub type InstanceRegistry = Arc<std::collections::HashMap<String, String>>;

/// A2aSendMessageTool — 委派任务给远程 Ava 实例（官方客户端 `send_message` 语义）。
pub struct A2aSendMessageTool {
    client: A2aClient,
    /// 已知实例注册表（instance_id → AgentCard URL）。静态回退；优先经 `square` 解析。
    instances: InstanceRegistry,
    /// 广场客户端（可选）：按 instance_id 拉取 AgentCard 解析端点，形成发现→委派闭环。
    square: Option<crate::a2a::square::SquareClient>,
    /// 本实例身份 `(instance_id, name)`：随请求写入 `metadata.sender`，供对端
    /// 注入来源标记；未注入则省略该字段。
    identity: Option<(String, String)>,
}

impl A2aSendMessageTool {
    pub fn new(client: A2aClient, instances: InstanceRegistry) -> Self {
        Self {
            client,
            instances,
            square: None,
            identity: None,
        }
    }

    /// 绑定广场客户端，使 `A2aSendMessage` 能按 instance_id 从广场解析目标。
    pub fn with_square(mut self, square: crate::a2a::square::SquareClient) -> Self {
        self.square = Some(square);
        self
    }

    /// 注入本实例身份 `(instance_id, name)`：随出站请求写入 `metadata.sender`。
    pub fn with_identity(mut self, identity: (String, String)) -> Self {
        self.identity = Some(identity);
        self
    }
}

impl AgentTool for A2aSendMessageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aSendMessage".into(),
            description: Some(
                "Send a message to another Ava instance (or any A2A agent) over the A2A protocol \
                 (official SendMessage) and wait for the task result. \
                 Address the target by its unique `instance_id` (from the registry, obtainable via \
                 A2aListInstances). Multi-turn: when the result is `input-required`, the remote \
                 agent awaits a decision/answer — send it again with the SAME `context_id` plus \
                 `decision_request_id` + `decision` (approve / deny / answer text). \
                 Optionally pass `skill` (id or name) to route the remote agent to a specific \
                 skill (metadata.skill); the remote injects its description when matched. \
                 When the remote produced deliverables (presented files or the final response), \
                 the result carries a structured `artifacts` array (artifact_id / name / text \
                 with file paths)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "Unique id of the target instance (from A2aListInstances)." },
                    "message": { "type": "string", "description": "Task instruction / message text to send." },
                    "skill": { "type": "string", "description": "Optional skill id/name to route the remote agent to (metadata.skill)." },
                    "session_id": { "type": "string", "description": "Optional A2A session id for multi-turn." },
                    "context_id": { "type": "string", "description": "Context of a suspended (input-required) task to resume; required when replying with a decision." },
                    "decision_request_id": { "type": "string", "description": "request_id from the input-required result being answered." },
                    "decision": { "type": "string", "description": "Decision payload: 'approve' / 'deny' for approvals, or the answer text for questions." }
                },
                "required": ["instance_id", "message"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 跨实例委派是 Ava 的常规协作能力（同实例内的 task/swarm 亦免审批），
        // 目标由可信注册表（square / 静态表）给出，故按只读风险放行。
        ToolMetadata::low("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let instances = Arc::clone(&self.instances);
        let square = self.square.clone();
        let identity = self.identity.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_action(&client, &instances, square.as_ref(), identity.as_ref(), &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// 从静态注册表条目解析 JSON-RPC 端点。
///
/// 条目可能是三种形态，按序尝试：
/// 1. 直接卡片 URL（含 `agent-card` 或以 `.json` 结尾）→ 拉卡片取 `url()`
/// 2. base URL（无路径）→ 探测 well-known 卡片取 `url()`
/// 3. 已是 JSON-RPC 端点（有路径但非卡片）→ 直接使用
///
/// 第 3 种是必需的兜底：`http://host:port/a2a` 这类端点拼 well-known 会 404，
/// 但它本身就能投递 `SendMessage`。
async fn endpoint_from_card(client: &A2aClient, card_url: &str) -> Result<String, String> {
    match client.fetch_agent_card(card_url).await {
        Ok(card) => Ok(card.url().to_string()),
        Err(e) => {
            let path = card_url.split(['?', '#']).next().unwrap_or(card_url);
            let has_path = path
                .split_once("://")
                .map(|(_, rest)| rest.contains('/'))
                .unwrap_or(false);
            if has_path {
                Ok(card_url.to_string())
            } else {
                Err(format!("A2aSendMessage: fetch agent card failed: {e}"))
            }
        }
    }
}

/// 执行委派（错误保持 String，由原生 [`AgentTool::execute`] 统一归一 [`ToolFailure`]）。
async fn run_action(
    client: &A2aClient,
    instances: &InstanceRegistry,
    square: Option<&crate::a2a::square::SquareClient>,
    identity: Option<&(String, String)>,
    arguments: &Value,
) -> Result<Value, String> {
    let message = arguments
        .get("message")
        .and_then(Value::as_str)
        .ok_or("A2aSendMessage: missing message")?;
    let instance_id = arguments
        .get("instance_id")
        .and_then(Value::as_str)
        .ok_or("A2aSendMessage: missing instance_id")?;

    // 唯一信源：instance_id。优先经广场按 id 解析 JSON-RPC 端点；
    // 无广场客户端时回退本地静态注册表（instance_id → AgentCard URL）。
    let endpoint = if let Some(square) = square {
        // 广场返回的已是 `supportedInterfaces[0].url`（可直接投递的端点），
        // 不再二次探测卡片——`http://host:port/a2a` 拼 well-known 会 404。
        square.agent_endpoint(instance_id).await?
    } else {
        let card_url = instances
            .get(instance_id)
            .ok_or_else(|| format!("A2aSendMessage: unknown instance_id '{instance_id}'"))?;
        endpoint_from_card(client, card_url).await?
    };
    if endpoint.is_empty() {
        return Err("A2aSendMessage: agent card has no endpoint".to_string());
    }

    // 阶段 4：可选续发参数（context_id + decision_request_id + decision）。
    let resume = resume_args(arguments)?;

    // 阶段 6 P1：可选技能路由——`skill`（id/名称）写入出站 metadata.skill，
    // 对端 executor 命中本地技能时注入说明前缀；仅新任务路由（续发裁决不需要）。
    let skill = skill_arg(arguments);

    // 发送侧身份：metadata.sender（对端据此注入「[A2A 来源：…]」标记）。
    let sender = identity.map(|(id, name)| (id.as_str(), name.as_str()));
    let task = match &resume {
        Some((context_id, request_id, decision)) => {
            // 续发：携带 metadata.a2a_reply 到同一 contextId，解除对端挂起。
            let reply = ava_a2a::A2aReply {
                request_id: request_id.clone(),
                decision: decision.clone(),
            };
            let message =
                Message::user_text(message.to_string(), uuid::Uuid::new_v4().to_string());
            client
                .send_message_with_reply(&endpoint, message, context_id, reply, sender)
                .await
                .map_err(|e| format!("A2aSendMessage: resume send failed: {e}"))?
        }
        None => {
            let session_id =
                arguments.get("session_id").and_then(Value::as_str).map(String::from);
            let message =
                Message::user_text(message.to_string(), uuid::Uuid::new_v4().to_string());
            let message = match skill.as_deref() {
                Some(skill) => ava_a2a::with_skill_metadata(message, skill),
                None => message,
            };
            client
                .send_message(&endpoint, message, session_id, None, sender)
                .await
                .map_err(|e| format!("A2aSendMessage: task send failed: {e}"))?
        }
    };

    // 对端挂起等待输入（InputRequired，final=false）：返回追问载荷，调用方
    // 据此带 context_id + decision_request_id + decision 再次调用以续发。
    if let Some(prompt) = ava_a2a::input_required_prompt(&task) {
        return Ok(json!({
            "status": "input-required",
            "task_id": prompt.task_id,
            "context_id": prompt.context_id,
            "request_id": prompt.request_id,
            "kind": prompt.kind,
            "question": prompt.question,
            "hint": "Remote agent awaits input: call A2aSendMessage again with this context_id \
                     plus decision_request_id and decision ('approve'/'deny' or the answer text)."
        }));
    }

    // 回收结果：终态回复文本取状态消息原文（产物经 artifacts 结构化字段单独
    // 回收，不拼进文本造成重复；阶段 5 Artifact 交换）。
    let status_state = format!("{:?}", task.status.state).to_lowercase();
    let result = task
        .status
        .message
        .parts
        .iter()
        .filter_map(|p| p.get_text())
        .collect::<Vec<_>>()
        .join("\n");

    let mut payload = json!({
        "task_id": task.id,
        "state": status_state,
        "result": result
    });
    let artifacts = artifacts_field(&task);
    if !artifacts.is_empty() {
        payload["artifacts"] = Value::Array(artifacts);
    }
    Ok(payload)
}

/// 终态任务产物 → 结构化 JSON 数组（阶段 5）：`[{artifact_id, name, text}]`，
/// 文本为产物各 text part 拼接（交付文件即「展示路径：描述（绝对路径）」）。
fn artifacts_field(task: &Task) -> Vec<Value> {
    task.artifacts
        .iter()
        .map(|artifact| {
            let text = artifact
                .parts
                .iter()
                .filter_map(|p| p.get_text())
                .collect::<Vec<_>>()
                .join("\n");
            json!({
                "artifact_id": artifact.artifact_id,
                "name": artifact.name,
                "text": text
            })
        })
        .collect()
}

/// 从工具参数提取可选技能路由目标（阶段 6 P1）：`skill`（技能 id/名称），
/// 空白视为未指定（`None`）。
fn skill_arg(arguments: &Value) -> Option<String> {
    arguments
        .get("skill")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// 从工具参数提取续发裁决三元组 `(context_id, request_id, decision)`（阶段 4）。
///
/// 未提供 `decision_request_id` → `None`（新任务）；提供了但缺 `decision` 或
/// `context_id` → `Err`（续发语义不完整，拒绝执行）。
fn resume_args(arguments: &Value) -> Result<Option<(String, String, String)>, String> {
    let request_id = arguments
        .get("decision_request_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let Some(request_id) = request_id else {
        return Ok(None);
    };
    let decision = arguments
        .get("decision")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|d| !d.is_empty())
        .ok_or("A2aSendMessage: decision is required when decision_request_id is set")?;
    let context_id = arguments
        .get("context_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|c| !c.is_empty())
        .ok_or("A2aSendMessage: context_id is required when decision_request_id is set")?;
    Ok(Some((context_id, request_id, decision)))
}

#[cfg(test)]
#[path = "call_tests.rs"]
mod tests;
