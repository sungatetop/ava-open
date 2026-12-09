//! A2A Client 薄封装：基于 `a2a-rs` 的 JSON-RPC 绑定，按目标端点发起调用。
//!
//! 让 Ava 实例作为客户端，发现（fetch_agent_card）并调用其他 Ava 实例
//! （SendMessage / GetTask / CancelTask），实现跨实例协作。与 `a2a-rs` 自带的
//! `JsonRpcClient`（构造时绑定 base_url）不同，本封装保留「每次调用指定端点」
//! 的形态，便于对多个远端实例复用同一份认证配置。

use std::time::{Duration, Instant};

use a2a_rs::domain::SendCompletion;
use a2a_rs::domain::TaskStateExt;
use a2a_rs::{
    A2AError, AgentCard, ClientConfig, JsonRpcClient, Message, Task, Transport,
};
use futures_util::{Stream, StreamExt};

use crate::{Artifact, StreamEvent, StreamItem, TaskArtifactUpdateEvent};

/// 流式订阅等待预算：流由服务端在任务落地帧后收尾，此上限对齐接收侧
/// drive_turn 的单事件 300s 超时（防对端悬挂拖死调用方）。
const SEND_STREAM_WAIT: Duration = Duration::from_secs(300);

/// 无流式订阅能力时的退化轮询预算/间隔（对齐 a2a-rs `WhenSettled` 服务端
/// 默认 25s 预算，保持旧阻塞语义）。
const SEND_POLL_BUDGET: Duration = Duration::from_secs(25);
const SEND_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// A2A 客户端（v1.0，JSON-RPC 绑定）。
#[derive(Debug, Clone, Default)]
pub struct A2aClient {
    /// 默认认证 token（Bearer）。
    token: Option<String>,
    /// 请求超时（秒）；`None` 使用 a2a-rs 默认（30s）。
    timeout_secs: Option<u64>,
}

impl A2aClient {
    pub fn new(token: Option<String>) -> Self {
        A2aClient {
            token,
            timeout_secs: None,
        }
    }

    /// 设置请求超时（秒）。
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    /// AgentCard 发现所需的客户端配置。
    pub fn config(&self) -> ClientConfig {
        let mut config = ClientConfig::new();
        if let Some(token) = &self.token {
            config = config.with_auth_token(token.clone());
        }
        if let Some(secs) = self.timeout_secs {
            config = config.with_timeout(secs);
        }
        config
    }

    /// 发现 AgentCard：`card_url` 可为服务 base URL（a2a-rs 按约定探测
    /// well-known 路径），也可为直接给出的卡片 URL（路径含 agent-card）。
    pub async fn fetch_agent_card(&self, card_url: &str) -> Result<AgentCard, A2AError> {
        let path = card_url.split(['?', '#']).next().unwrap_or(card_url);
        if path.ends_with(".json") || path.contains("agent-card") {
            return self.fetch_card_direct(card_url).await;
        }
        a2a_rs::fetch_agent_card_with(card_url, &self.config()).await
    }

    /// 直接 GET 卡片 URL 并解析 AgentCard。
    async fn fetch_card_direct(&self, url: &str) -> Result<AgentCard, A2AError> {
        let mut req = reqwest::Client::new().get(url);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        if let Some(secs) = self.timeout_secs {
            req = req.timeout(std::time::Duration::from_secs(secs));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| A2AError::Internal(format!("agent card GET {url}: {e}")))?;
        if !resp.status().is_success() {
            return Err(A2AError::Internal(format!(
                "agent card GET {url}: HTTP {}",
                resp.status()
            )));
        }
        resp.json::<AgentCard>()
            .await
            .map_err(|e| A2AError::Internal(format!("failed to parse agent card JSON: {e}")))
    }

    /// 构造指向 `endpoint` 的 JSON-RPC 传输。
    fn transport(&self, endpoint: &str) -> Result<JsonRpcClient, A2AError> {
        let mut client = match &self.token {
            Some(token) => JsonRpcClient::with_auth(endpoint.to_string(), token.clone()),
            None => JsonRpcClient::new(endpoint.to_string()),
        };
        if let Some(secs) = self.timeout_secs {
            client = client.with_timeout(secs);
        }
        Ok(client)
    }

    /// 发送消息并委派任务（官方客户端 `send_message` 语义，阻塞至任务落地）。
    ///
    /// 阶段 5：升级为官方 StreamResponse 消费——先 `WhenCreated` 落地任务，再
    /// 订阅其更新流，累计 `TaskArtifactUpdateEvent`，终态返回的任务附带
    /// `artifacts[]`（结构化产物）。同步完成的任务（echo 类）直接返回；对端
    /// 无流式订阅能力时退化为轮询等待落地（产物丢弃）。
    ///
    /// `task_id` 可选：提供则续接该任务，`None` 由服务端生成（从返回任务的
    /// `id` 读取）；`session_id` 映射为 contextId；`sender` 为 `(instance_id,
    /// name)` 元组，写入消息 `metadata.sender`（本实例身份，供对端注入来源
    /// 标记；`None` 则省略该字段）。
    pub async fn send_message(
        &self,
        endpoint: &str,
        message: Message,
        session_id: Option<String>,
        task_id: Option<String>,
        sender: Option<(&str, &str)>,
    ) -> Result<Task, A2AError> {
        self.send_and_collect(endpoint, message, session_id, task_id, outbound_metadata(sender, None))
            .await
    }

    /// 委派任务并立即返回（`SendCompletion::WhenCreated`），由调用方自行轮询。
    pub async fn send_nowait(
        &self,
        endpoint: &str,
        message: Message,
        session_id: Option<String>,
        task_id: Option<String>,
        sender: Option<(&str, &str)>,
    ) -> Result<Task, A2AError> {
        self.send_with_completion(
            endpoint,
            message,
            session_id,
            task_id,
            sender,
            SendCompletion::WhenCreated,
        )
        .await
    }

    /// 委派任务，显式指定完成语义。
    pub async fn send_with_completion(
        &self,
        endpoint: &str,
        message: Message,
        session_id: Option<String>,
        task_id: Option<String>,
        sender: Option<(&str, &str)>,
        completion: SendCompletion,
    ) -> Result<Task, A2AError> {
        self.send_inner(
            endpoint,
            message,
            session_id,
            task_id,
            outbound_metadata(sender, None),
            completion,
        )
        .await
    }

    /// 续发裁决（阶段 4 input-required 闭环）：向**同一 contextId** 发送携带
    /// `metadata.a2a_reply = {request_id, decision}` 的消息，供对端 executor
    /// 经审批/提问回填通道解除挂起并驱动下一轮。阻塞语义同 [`Self::send_message`]
    /// （阶段 5：含订阅流产物累计）。
    pub async fn send_message_with_reply(
        &self,
        endpoint: &str,
        message: Message,
        context_id: &str,
        reply: A2aReply,
        sender: Option<(&str, &str)>,
    ) -> Result<Task, A2AError> {
        self.send_and_collect(
            endpoint,
            message,
            Some(context_id.to_string()),
            None,
            outbound_metadata(sender, Some(&reply)),
        )
        .await
    }

    /// 原始发送内部通路：外发 metadata 装配 + 传输投递（`send_nowait` /
    /// `send_with_completion` 等不消费产物事件的路径）。
    async fn send_inner(
        &self,
        endpoint: &str,
        message: Message,
        session_id: Option<String>,
        task_id: Option<String>,
        metadata: Option<buffa_types::google::protobuf::Struct>,
        completion: SendCompletion,
    ) -> Result<Task, A2AError> {
        let message = with_metadata(message, metadata);
        let transport = self.transport(endpoint)?;
        Transport::send_task_message(
            &transport,
            task_id.as_deref(),
            &message,
            session_id.as_deref(),
            None,
            completion,
        )
        .await
    }

    /// 阻塞发送统一内部通路（阶段 5）：`WhenCreated` 落地任务 → 订阅其更新流
    /// 累计产物 → 取终态任务并附带 `artifacts[]`。
    async fn send_and_collect(
        &self,
        endpoint: &str,
        message: Message,
        session_id: Option<String>,
        task_id: Option<String>,
        metadata: Option<buffa_types::google::protobuf::Struct>,
    ) -> Result<Task, A2AError> {
        let message = with_metadata(message, metadata);
        let transport = self.transport(endpoint)?;
        let initial = Transport::send_task_message(
            &transport,
            task_id.as_deref(),
            &message,
            session_id.as_deref(),
            None,
            SendCompletion::WhenCreated,
        )
        .await?;

        // 同步完成（echo 类处理器）：无需订阅，直接返回落地任务。
        if initial.status.state.is_settled() {
            return Ok(initial);
        }

        // 订阅更新流累计产物；流由服务端在落地帧后收尾。对端无流式订阅能力时
        // 退化为轮询等待落地（预算对齐 WhenSettled 服务端默认），产物丢弃。
        let collected = match transport.subscribe_to_task(&initial.id, None, None).await {
            Ok(stream) => drain_artifacts(stream, SEND_STREAM_WAIT).await,
            Err(_) => {
                let deadline = Instant::now() + SEND_POLL_BUDGET;
                loop {
                    match self.get(endpoint, &initial.id).await {
                        Ok(task) if task.status.state.is_settled() => break,
                        Ok(_) if Instant::now() >= deadline => break,
                        Ok(_) => tokio::time::sleep(SEND_POLL_INTERVAL).await,
                        Err(_) => break,
                    }
                }
                Vec::new()
            }
        };

        // 终态任务（含最终回复历史）附带累计产物：服务端 InMemoryTaskStorage
        // 无产物持久化端口（SDK 已知缺口），官方语义即订阅方自行拼装。
        let mut task = self.get(endpoint, &initial.id).await?;
        attach_artifacts(&mut task, collected);
        Ok(task)
    }

    /// 查询任务状态。
    pub async fn get(&self, endpoint: &str, id: &str) -> Result<Task, A2AError> {
        let transport = self.transport(endpoint)?;
        Transport::get_task(&transport, id, None).await
    }

    /// 取消任务。
    pub async fn cancel(&self, endpoint: &str, id: &str) -> Result<Task, A2AError> {
        let transport = self.transport(endpoint)?;
        Transport::cancel_task(&transport, id).await
    }
}

/// 续发裁决载荷（阶段 4 input-required 闭环）：写入出站消息
/// `metadata.a2a_reply`。对端 executor 据此按 `request_id` 经审批/提问回填
/// 通道解除挂起（`decision`：审批为 `approve`/`deny`；提问为回答文本）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct A2aReply {
    pub request_id: String,
    pub decision: String,
}

/// 对端 `InputRequired`（final=false）返回的追问载荷（阶段 4 发送侧返回点）：
/// 调用方据 `context_id` 续发（[`A2aClient::send_message_with_reply`]）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InputRequiredPrompt {
    pub task_id: String,
    pub context_id: String,
    pub request_id: String,
    /// 挂起类别：`approval`（审批裁决）/ `question`（提问回答）。
    pub kind: String,
    pub question: String,
}

/// 出站 metadata 附着：`Some(metadata)` 写入消息 `metadata` 字段（buffa
/// MessageField 写法），`None` 原样返回。
///
/// 阶段 6 P1：**合并而非覆盖**——保留调用方预置的 metadata 键（如技能路由
/// 的 `skill`），出站装配键（`sender` / `a2a_reply`）在同名冲突时优先。
fn with_metadata(
    mut message: Message,
    metadata: Option<buffa_types::google::protobuf::Struct>,
) -> Message {
    let Some(outbound) = metadata else {
        return message;
    };
    let mut base: serde_json::Map<String, serde_json::Value> = message
        .metadata
        .as_option()
        .and_then(|m| serde_json::to_value(m).ok())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if let Ok(out) = serde_json::to_value(&outbound)
        .and_then(serde_json::from_value::<serde_json::Map<String, serde_json::Value>>)
    {
        for (key, value) in out {
            base.insert(key, value);
        }
    }
    if let Ok(merged) = serde_json::from_value::<buffa_types::google::protobuf::Struct>(
        serde_json::Value::Object(base),
    ) {
        message.metadata = Some(merged).into();
    }
    message
}

/// 出站技能路由（阶段 6 P1）：`skill`（技能 id/名称）写入消息
/// `metadata.skill`，接收侧 executor 命中本地技能时注入说明前缀。
/// 发送链路对 metadata 做合并，预置键与 `sender` / `a2a_reply` 共存。
pub fn with_skill_metadata(mut message: Message, skill: &str) -> Message {
    let skill = skill.trim();
    if skill.is_empty() {
        return message;
    }
    if let Ok(structured) = serde_json::from_value::<buffa_types::google::protobuf::Struct>(
        serde_json::json!({ "skill": skill }),
    ) {
        message.metadata = Some(structured).into();
    }
    message
}

/// 消费任务更新流并累计产物（官方 StreamResponse 四类事件消费：`task` /
/// `status_update` / `artifact_update`——仅 artifact_update 进累计表）。流由
/// 服务端在任务落地帧后收尾；`budget` 兜底防对端悬挂（超时返回已收集产物）。
async fn drain_artifacts<S>(mut stream: S, budget: Duration) -> Vec<Artifact>
where
    S: Stream<Item = Result<StreamEvent, A2AError>> + Unpin,
{
    let mut collected: Vec<Artifact> = Vec::new();
    let _ = tokio::time::timeout(budget, async {
        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => {
                    if let StreamItem::ArtifactUpdate(update) = event.item {
                        collect_artifact(&mut collected, update);
                    }
                }
                Err(_) => break,
            }
        }
    })
    .await;
    collected
}

/// 产物累计（官方 artifact-update 语义）：同 `artifact_id` 重发（分块
/// append/replace）以最新为准，其余按首现顺序追加。
fn collect_artifact(into: &mut Vec<Artifact>, update: TaskArtifactUpdateEvent) {
    match into
        .iter_mut()
        .find(|a| a.artifact_id == update.artifact.artifact_id)
    {
        Some(slot) => *slot = update.artifact,
        None => into.push(update.artifact),
    }
}

/// 终态任务附带累计产物：按 `artifact_id` 去重（已携带的不覆盖）。
fn attach_artifacts(task: &mut Task, collected: Vec<Artifact>) {
    for artifact in collected {
        if task
            .artifacts
            .iter()
            .any(|a| a.artifact_id == artifact.artifact_id)
        {
            continue;
        }
        task.add_artifact(artifact);
    }
}

/// 出站 metadata 装配：`sender`（阶段 3 身份）与 `a2a_reply`（阶段 4 裁决）
/// 合并进同一 Struct；两者皆缺省时返回 `None`（不带 metadata）。
fn outbound_metadata(
    sender: Option<(&str, &str)>,
    reply: Option<&A2aReply>,
) -> Option<buffa_types::google::protobuf::Struct> {
    if sender.is_none() && reply.is_none() {
        return None;
    }
    let mut obj = serde_json::Map::new();
    if let Some((instance_id, name)) = sender {
        obj.insert(
            "sender".to_string(),
            serde_json::json!({ "instance_id": instance_id, "name": name }),
        );
    }
    if let Some(reply) = reply {
        if let Ok(value) = serde_json::to_value(reply) {
            obj.insert("a2a_reply".to_string(), value);
        }
    }
    serde_json::from_value(serde_json::Value::Object(obj)).ok()
}

/// 识别对端 `InputRequired`（final=false）挂起返回：从任务状态消息提取追问
/// 文本与 `metadata.a2a_input = {request_id, kind}`。非 InputRequired 返回 `None`。
pub fn input_required_prompt(task: &Task) -> Option<InputRequiredPrompt> {
    if task.status.state != a2a_rs::TaskState::InputRequired {
        return None;
    }
    let message = task.status.message.as_option()?;
    let question = message
        .parts
        .iter()
        .filter_map(|p| p.get_text().map(str::to_string))
        .collect::<Vec<_>>()
        .join("\n");
    let metadata = message.metadata.as_option()?;
    let json = serde_json::to_value(metadata).ok()?;
    let input = json.get("a2a_input")?;
    let request_id = input.get("request_id")?.as_str()?.to_string();
    let kind = input
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("approval")
        .to_string();
    Some(InputRequiredPrompt {
        task_id: task.id.clone(),
        context_id: task.context_id.clone(),
        request_id,
        kind,
        question,
    })
}

/// 便捷：从 Task 中提取文本结果（状态消息 + 工件中的文本段，按序拼接）。
///
/// 不按任务状态过滤：`InputRequired` 等中断态下返回的是 Agent 的追问文本，
/// 与终止态的最终结果同等有用；调用方需要时可自行检查 `task.status.state`。
pub fn result_text(task: &Task) -> Option<String> {
    let mut texts: Vec<String> = task
        .status
        .message
        .parts
        .iter()
        .filter_map(|p| p.get_text().map(str::to_string))
        .collect();
    for artifact in &task.artifacts {
        for part in &artifact.parts {
            if let Some(text) = part.get_text() {
                texts.push(text.to_string());
            }
        }
    }
    if texts.is_empty() {
        None
    } else {
        Some(texts.join("\n"))
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
