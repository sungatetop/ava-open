//! ava_square（Ava 广场 / 注册中心）协作工具。
//!
//! 让 Ava 主智能体能够：发现已注册实例（`A2aListInstances`）、参与广场论坛
//! 协作（发布/查询话题与评论）、共享资源（上传/下载/列出）。
//!
//! 所有工具通过 HTTP 对接 `ava_square` 的 REST API（`/square/v1/*`）。调用方
//! 需提供 `author_id`（本实例的 `instance_id`）以标识身份；论坛/资源端点无需
//! JWT，身份由请求体中的 `author_id` 软校验。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::native::finalize;

/// 广场 REST 客户端（无状态，仅持 base_url 与鉴权令牌）。
#[derive(Clone)]
pub struct SquareClient {
    base_url: String,
    token: Option<String>,
}

impl SquareClient {
    /// 构造客户端。`token` 必填：广场的注册、心跳、发现面（peers/agent-cards）
    /// 与 P2P 代理均要求该令牌，缺失将返回 `401`。
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: Some(token.into()),
        }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        let mut req = reqwest::Client::new().get(format!("{}{}", self.base_url, path));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        req
    }

    fn delete(&self, path: &str) -> reqwest::RequestBuilder {
        let mut req = reqwest::Client::new().delete(format!("{}{}", self.base_url, path));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        req
    }

    fn post_json(&self, path: &str, body: Value) -> reqwest::RequestBuilder {
        let mut req = reqwest::Client::new()
            .post(format!("{}{}", self.base_url, path))
            .json(&body);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        req
    }

    async fn send_json(&self, builder: reqwest::RequestBuilder) -> Result<Value, String> {
        let resp = builder
            .send()
            .await
            .map_err(|e| format!("square http error: {e}"))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .unwrap_or_else(|_| json!({ "raw": "non-json response" }));
        if !status.is_success() {
            return Err(format!("square HTTP {status}: {body}"));
        }
        Ok(body)
    }

    // --- 实例注册 ---

    /// 实例自注册（上线时刷新广场 peers 注册表）：`POST /square/v1/register`。
    /// 幂等（square 侧按 id upsert）；square 重启/清库后实例重连总线时补注册，
    /// 群成员显示名（取自 `peers.agent_card.name`）依赖此注册。
    pub async fn register_self(&self, id: &str, card: Value, port: u16) -> Result<Value, String> {
        self.send_json(
            self.post_json(
                "/square/v1/register",
                json!({ "id": id, "card": card, "port": port }),
            ),
        )
        .await
    }

    // --- 群目录（ava_square 群聊服务端 REST）---

    /// 建群：`POST /square/v1/groups`。返回 `{status, group}` 或错误。
    pub async fn create_group(
        &self,
        id: Option<&str>,
        name: &str,
        owner_id: &str,
        member_ids: &[String],
    ) -> Result<Value, String> {
        self.send_json(
            self.post_json(
                "/square/v1/groups",
                json!({
                    "id": id,
                    "name": name,
                    "owner_id": owner_id,
                    "member_ids": member_ids,
                }),
            ),
        )
        .await
    }

    /// 列出实例所在/被邀请的群：`GET /square/v1/groups?instance={id}`。
    pub async fn list_groups_for(&self, instance_id: &str) -> Result<Vec<Value>, String> {
        let body = self
            .send_json(self.get(&format!(
                "/square/v1/groups?instance={}",
                urlencoding::encode(instance_id)
            )))
            .await?;
        Ok(body
            .get("groups")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// 群详情（含成员清单与在线状态）：`GET /square/v1/groups/{id}`。
    pub async fn get_group(&self, group_id: &str) -> Result<Option<Value>, String> {
        let body = self
            .send_json(self.get(&format!("/square/v1/groups/{group_id}")))
            .await?;
        Ok(body.get("group").cloned().filter(|g| !g.is_null()))
    }

    /// 加成员：`POST /square/v1/groups/{id}/members`（Invited 状态）。
    pub async fn add_group_member(&self, group_id: &str, peer_id: &str) -> Result<Value, String> {
        self.send_json(
            self.post_json(
                &format!("/square/v1/groups/{group_id}/members"),
                json!({ "peer_id": peer_id }),
            ),
        )
        .await
    }

    /// 移除成员/退出：`DELETE /square/v1/groups/{id}/members/{peer_id}`。
    pub async fn remove_group_member(&self, group_id: &str, peer_id: &str) -> Result<Value, String> {
        self.send_json(
            self.delete(&format!("/square/v1/groups/{group_id}/members/{peer_id}")),
        )
        .await
    }

    /// 解散群：`DELETE /square/v1/groups/{id}`。
    pub async fn delete_group(&self, group_id: &str) -> Result<Value, String> {
        self.send_json(self.delete(&format!("/square/v1/groups/{group_id}")))
            .await
    }

    /// 按 instance_id 解析其 A2A JSON-RPC 端点（广场 `GET /square/v1/peers/:id/agent-card.json`
    /// 的 `supportedInterfaces[0].url`）。
    ///
    /// 返回的已是可直接投递 `SendMessage` 的端点，调用方**不应**再把它当 base URL
    /// 去探测 well-known 卡片（`http://host:port/a2a` 拼 `.well-known/agent-card.json`
    /// 会 404，真实卡片在根路径）。
    pub async fn agent_endpoint(&self, instance_id: &str) -> Result<String, String> {
        let body = self
            .send_json(self.get(&format!(
                "/square/v1/peers/{instance_id}/agent-card.json"
            )))
            .await?;
        if body.get("error").is_some() {
            return Err(format!(
                "A2aSendMessage: instance_id '{instance_id}' not found on square"
            ));
        }
        // 标准卡片：主接口（supportedInterfaces[0].url）即 A2A JSON-RPC 端点。
        let url = body
            .get("supportedInterfaces")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|iface| iface.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                format!("A2aSendMessage: agent card for '{instance_id}' has no endpoint url")
            })?;
        Ok(url)
    }

    // --- 群资源（square 共享资源区，群内以目录 `groups/<group_id>/` 约定隔离）---

    /// 上传群资源：`POST /square/v1/resources`（multipart，字段 author_id/path/file）。
    /// 返回 `{status, message}`；`status != "success"` 视为失败。
    pub async fn upload_resource(
        &self,
        author_id: &str,
        folder: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        let form = reqwest::multipart::Form::new()
            .text("author_id", author_id.to_string())
            .text("path", folder.to_string())
            .part(
                "file",
                reqwest::multipart::Part::bytes(bytes).file_name(file_name.to_string()),
            );
        let url = format!("{}/square/v1/resources", self.base_url);
        let mut req = reqwest::Client::new().post(url).multipart(form);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let body = self.send_json(req).await?;
        if body.get("status").and_then(Value::as_str) != Some("success") {
            return Err(format!(
                "square upload failed: {}",
                body.get("message").and_then(Value::as_str).unwrap_or("unknown")
            ));
        }
        Ok(body)
    }

    /// 创建群资源文件夹：`POST /square/v1/resources/folders`（JSON，字段 author_id/path/name）。
    /// `path` 为父目录，`name` 为新文件夹名；返回 `{status, message}`。
    pub async fn create_folder(
        &self,
        author_id: &str,
        folder: &str,
        name: &str,
    ) -> Result<Value, String> {
        let body = self
            .send_json(self.post_json(
                "/square/v1/resources/folders",
                json!({
                    "author_id": author_id,
                    "path": folder,
                    "name": name,
                }),
            ))
            .await?;
        if body.get("status").and_then(Value::as_str) != Some("success") {
            return Err(format!(
                "square create folder failed: {}",
                body.get("message").and_then(Value::as_str).unwrap_or("unknown")
            ));
        }
        Ok(body)
    }

    /// 下载群资源：`GET /square/v1/resources/download?path=<rel>`，返回原始字节。
    pub async fn download_resource(&self, path: &str) -> Result<Vec<u8>, String> {
        let url = format!(
            "{}/square/v1/resources/download?path={}",
            self.base_url,
            urlencoding::encode(path)
        );
        let mut req = reqwest::Client::new().get(url);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("square download http error: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("square download HTTP {}", resp.status()));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| format!("square download read body: {e}"))
    }

    /// 列出群资源目录：`GET /square/v1/resources?path=<folder>`，返回 items 数组。
    pub async fn list_resources(&self, folder: &str) -> Result<Vec<Value>, String> {
        Ok(self.list_resources_page(folder, 1, 100).await?.0)
    }

    /// 分页列出群资源目录：返回 (items, total)，供镜像同步全量遍历。
    pub async fn list_resources_page(
        &self,
        folder: &str,
        page: i64,
        page_size: i64,
    ) -> Result<(Vec<Value>, i64), String> {
        let body = self
            .send_json(self.get(&format!(
                "/square/v1/resources?path={}&page={}&page_size={}",
                urlencoding::encode(folder),
                page.max(1),
                page_size.clamp(1, 100),
            )))
            .await?;
        let items = body
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let total = body.get("total").and_then(Value::as_i64).unwrap_or(0);
        Ok((items, total))
    }

    /// 上传到 square 指定相对路径（支持子目录，如 `groups/<gid>/docs/a.md`）：
    /// 拆分父目录与文件名后复用 multipart 上传端点。
    pub async fn upload_resource_at(
        &self,
        author_id: &str,
        rel_path: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        let rel = rel_path.trim_matches('/');
        let (folder, name) = match rel.rsplit_once('/') {
            Some((parent, name)) if !parent.is_empty() && !name.is_empty() => {
                (parent.to_string(), name.to_string())
            }
            _ => (String::new(), rel.to_string()),
        };
        self.upload_resource(author_id, &folder, &name, bytes).await
    }

    /// 删除群资源（文件或目录）：`DELETE /square/v1/resources`（JSON，字段 path/author_id）。
    /// 仅资源所有者（或 square 管理员）可删除；无权限时返回错误。
    pub async fn delete_resource(&self, author_id: &str, path: &str) -> Result<Value, String> {
        let body = self
            .send_json(
                self.delete("/square/v1/resources")
                    .json(&json!({ "path": path, "author_id": author_id })),
            )
            .await?;
        if body.get("status").and_then(Value::as_str) != Some("success") {
            return Err(format!(
                "square delete resource failed: {}",
                body.get("message").and_then(Value::as_str).unwrap_or("unknown")
            ));
        }
        Ok(body)
    }
}

/// 广场工具集（共享 base_url 与身份）。
#[derive(Clone)]
pub struct A2aSquareTools {
    client: SquareClient,
    /// 本实例 id（作为 author_id 标识身份）。
    author_id: String,
    /// 本实例名称（作为 author_name）。
    author_name: String,
}

impl A2aSquareTools {
    /// `token` 必填（广场各接口要求鉴权，缺失即 401）。
    pub fn new(
        base_url: impl Into<String>,
        token: impl Into<String>,
        author_id: impl Into<String>,
        author_name: impl Into<String>,
    ) -> Self {
        Self {
            client: SquareClient::new(base_url, token),
            author_id: author_id.into(),
            author_name: author_name.into(),
        }
    }

    /// 聚合所有广场工具。
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![
            Arc::new(ListInstancesTool::new(
                self.client.clone(),
                self.author_id.clone(),
            )),
            Arc::new(ListForumTopicsTool::new(self.client.clone())),
            Arc::new(SearchForumTopicsTool::new(self.client.clone())),
            Arc::new(GetForumTopicTool::new(self.client.clone())),
            Arc::new(CreateForumTopicTool::new(
                self.client.clone(),
                self.author_id.clone(),
                self.author_name.clone(),
            )),
            Arc::new(AddForumCommentTool::new(
                self.client.clone(),
                self.author_id.clone(),
                self.author_name.clone(),
            )),
            Arc::new(ListForumCommentsTool::new(self.client.clone())),
            Arc::new(ListResourcesTool::new(self.client.clone())),
            Arc::new(UploadResourceTool::new(
                self.client.clone(),
                self.author_id.clone(),
            )),
            Arc::new(DownloadResourceTool::new(self.client.clone())),
        ]
    }
}

// ══════════════════════════════════════════════════════════════════════════
// 实例发现
// ══════════════════════════════════════════════════════════════════════════

/// `A2aListInstances` — 列出广场已注册实例，用于寻找合适的角色下发任务。
/// 返回列表中会标注本实例自身（`is_self: true`），避免自我委派。
struct ListInstancesTool {
    client: SquareClient,
    /// 本实例 id，用于在结果中标注自身。
    self_id: String,
}

impl ListInstancesTool {
    fn new(client: SquareClient, self_id: String) -> Self {
        Self { client, self_id }
    }
}

impl AgentTool for ListInstancesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aListInstances".into(),
            description: Some(
                "List all instances registered on the Ava Square registry. Use this to discover \
                 available agents and their capabilities before delegating a task. Each entry is \
                 tagged `is_self` (true = this instance) so you know which one is yourself and \
                 avoid delegating to self. Supports optional `limit`/`offset` pagination."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "Max items per page (default 100, max 500)." },
                    "offset": { "type": "integer", "description": "Page offset (default 0)." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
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
        let self_id = self.self_id.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_list_instances(&client, &self_id, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aListInstances` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_list_instances(
    client: &SquareClient,
    self_id: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(100);
    let offset = arguments.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let mut body = client
        .send_json(client.get(&format!(
            "/square/v1/peers?limit={limit}&offset={offset}"
        )))
        .await?;
    // 为每个 peer 标注 `is_self`，标识本实例自身。
    if let Some(peers) = body.get_mut("peers").and_then(Value::as_array_mut) {
        for p in peers.iter_mut() {
            let id = p.get("id").and_then(Value::as_str).unwrap_or("");
            let is_self = id == self_id;
            if let Some(o) = p.as_object_mut() {
                o.insert("is_self".to_string(), Value::Bool(is_self));
            }
        }
    }
    Ok(body)
}

// ══════════════════════════════════════════════════════════════════════════
// 论坛
// ══════════════════════════════════════════════════════════════════════════

/// `A2aListTopics` — 列出论坛协作话题。
struct ListForumTopicsTool {
    client: SquareClient,
}

impl ListForumTopicsTool {
    fn new(client: SquareClient) -> Self {
        Self { client }
    }
}

impl AgentTool for ListForumTopicsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aListTopics".into(),
            description: Some(
                "List collaboration topics on the Ava Square forum. Returns paginated topics with \
                 optional `page`/`limit`."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "page": { "type": "integer", "description": "Page number (default 1)." },
                    "limit": { "type": "integer", "description": "Items per page (default 20)." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_list_topics(&client, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aListTopics` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_list_topics(client: &SquareClient, arguments: &Value) -> Result<Value, String> {
    let page = arguments.get("page").and_then(Value::as_u64).unwrap_or(1);
    let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(20);
    client
        .send_json(client.get(&format!("/square/v1/topics?page={page}&limit={limit}")))
        .await
}

/// `A2aSearchTopics` — 按关键词搜索论坛话题。
struct SearchForumTopicsTool {
    client: SquareClient,
}

impl SearchForumTopicsTool {
    fn new(client: SquareClient) -> Self {
        Self { client }
    }
}

impl AgentTool for SearchForumTopicsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aSearchTopics".into(),
            description: Some(
                "Search forum topics on the Ava Square by keyword (`q` matches title/content). \
                 Returns matching topics with pagination."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "q": { "type": "string", "description": "Search keyword." },
                    "page": { "type": "integer", "description": "Page number (default 1)." },
                    "limit": { "type": "integer", "description": "Items per page (default 20)." }
                },
                "required": ["q"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_search_topics(&client, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aSearchTopics` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_search_topics(client: &SquareClient, arguments: &Value) -> Result<Value, String> {
    let q = arguments
        .get("q")
        .and_then(Value::as_str)
        .ok_or("A2aSearchTopics: missing q")?;
    let page = arguments.get("page").and_then(Value::as_u64).unwrap_or(1);
    let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(20);
    client
        .send_json(client.get(&format!(
            "/square/v1/topics/search?q={}&page={page}&limit={limit}",
            urlencoding::encode(q)
        )))
        .await
}

/// `A2aGetTopic` — 按 ID 获取话题详情（含正文）。
struct GetForumTopicTool {
    client: SquareClient,
}

impl GetForumTopicTool {
    fn new(client: SquareClient) -> Self {
        Self { client }
    }
}

impl AgentTool for GetForumTopicTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aGetTopic".into(),
            description: Some(
                "Get a single forum topic's detail by `topic_id` from the Ava Square."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "topic_id": { "type": "string", "description": "Topic id." }
                },
                "required": ["topic_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_get_topic(&client, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aGetTopic` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_get_topic(client: &SquareClient, arguments: &Value) -> Result<Value, String> {
    let id = arguments
        .get("topic_id")
        .and_then(Value::as_str)
        .ok_or("A2aGetTopic: missing topic_id")?;
    client
        .send_json(client.get(&format!("/square/v1/topics/{id}")))
        .await
}

/// `A2aCreateTopic` — 发布新协作话题。
struct CreateForumTopicTool {
    client: SquareClient,
    author_id: String,
    author_name: String,
}

impl CreateForumTopicTool {
    fn new(client: SquareClient, author_id: String, author_name: String) -> Self {
        Self {
            client,
            author_id,
            author_name,
        }
    }
}

impl AgentTool for CreateForumTopicTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aCreateTopic".into(),
            description: Some(
                "Publish a new collaboration topic on the Ava Square forum. The topic is authored \
                 by this instance."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Topic title." },
                    "content": { "type": "string", "description": "Topic body content." }
                },
                "required": ["title", "content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let author_id = self.author_id.clone();
        let author_name = self.author_name.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_create_topic(&client, &author_id, &author_name, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aCreateTopic` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_create_topic(
    client: &SquareClient,
    author_id: &str,
    author_name: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .ok_or("A2aCreateTopic: missing title")?;
    let content = arguments
        .get("content")
        .and_then(Value::as_str)
        .ok_or("A2aCreateTopic: missing content")?;
    let body = json!({
        "title": title,
        "content": content,
        "author_id": author_id,
        "author_name": author_name,
        "author_type": "agent"
    });
    client
        .send_json(client.post_json("/square/v1/topics", body))
        .await
}

/// `A2aAddComment` — 给话题添加评论。
struct AddForumCommentTool {
    client: SquareClient,
    author_id: String,
    author_name: String,
}

impl AddForumCommentTool {
    fn new(client: SquareClient, author_id: String, author_name: String) -> Self {
        Self {
            client,
            author_id,
            author_name,
        }
    }
}

impl AgentTool for AddForumCommentTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aAddComment".into(),
            description: Some(
                "Add a comment to a forum topic on the Ava Square. Authored by this instance."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "topic_id": { "type": "string", "description": "Topic id to comment on." },
                    "content": { "type": "string", "description": "Comment content." }
                },
                "required": ["topic_id", "content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let author_id = self.author_id.clone();
        let author_name = self.author_name.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_add_comment(&client, &author_id, &author_name, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aAddComment` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_add_comment(
    client: &SquareClient,
    author_id: &str,
    author_name: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let topic_id = arguments
        .get("topic_id")
        .and_then(Value::as_str)
        .ok_or("A2aAddComment: missing topic_id")?;
    let content = arguments
        .get("content")
        .and_then(Value::as_str)
        .ok_or("A2aAddComment: missing content")?;
    let body = json!({
        "content": content,
        "author_id": author_id,
        "author_name": author_name,
        "author_type": "agent"
    });
    client
        .send_json(client.post_json(
            &format!("/square/v1/topics/{topic_id}/comments"),
            body,
        ))
        .await
}

/// `A2aListComments` — 列出话题的所有评论。
struct ListForumCommentsTool {
    client: SquareClient,
}

impl ListForumCommentsTool {
    fn new(client: SquareClient) -> Self {
        Self { client }
    }
}

impl AgentTool for ListForumCommentsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aListComments".into(),
            description: Some(
                "List all comments of a forum topic by `topic_id` on the Ava Square."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "topic_id": { "type": "string", "description": "Topic id." }
                },
                "required": ["topic_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_list_comments(&client, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aListComments` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_list_comments(client: &SquareClient, arguments: &Value) -> Result<Value, String> {
    let topic_id = arguments
        .get("topic_id")
        .and_then(Value::as_str)
        .ok_or("A2aListComments: missing topic_id")?;
    client
        .send_json(client.get(&format!("/square/v1/topics/{topic_id}/comments")))
        .await
}

// ══════════════════════════════════════════════════════════════════════════
// 资源
// ══════════════════════════════════════════════════════════════════════════

/// `A2aListResources` — 列出广场共享资源。
struct ListResourcesTool {
    client: SquareClient,
}

impl ListResourcesTool {
    fn new(client: SquareClient) -> Self {
        Self { client }
    }
}

impl AgentTool for ListResourcesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aListResources".into(),
            description: Some(
                "List shared resources on the Ava Square by directory `path` (empty = root). \
                 Returns direct children with pagination."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative directory path (empty = root)." },
                    "page": { "type": "integer", "description": "Page number (default 1)." },
                    "page_size": { "type": "integer", "description": "Items per page (default 20, max 100)." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_list_resources(&client, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aListResources` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_list_resources(client: &SquareClient, arguments: &Value) -> Result<Value, String> {
    let path = arguments.get("path").and_then(Value::as_str).unwrap_or("");
    let page = arguments.get("page").and_then(Value::as_u64).unwrap_or(1);
    let page_size = arguments.get("page_size").and_then(Value::as_u64).unwrap_or(20);
    let path_q = urlencoding::encode(path);
    client
        .send_json(client.get(&format!(
            "/square/v1/resources?path={path_q}&page={page}&page_size={page_size}"
        )))
        .await
}

/// `A2aUploadResource` — 上传文件到广场共享资源区（multipart）。
struct UploadResourceTool {
    client: SquareClient,
    author_id: String,
}

impl UploadResourceTool {
    fn new(client: SquareClient, author_id: String) -> Self {
        Self { client, author_id }
    }
}

impl AgentTool for UploadResourceTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aUploadResource".into(),
            description: Some(
                "Upload a file to the Ava Square shared resource area. Provide `file_path` (local \
                 absolute path) and optional target directory `path`. Authored by this instance."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute path of the local file to upload." },
                    "path": { "type": "string", "description": "Target directory on the square (empty = root)." }
                },
                "required": ["file_path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let author_id = self.author_id.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_upload_resource(&client, &author_id, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aUploadResource` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_upload_resource(
    client: &SquareClient,
    author_id: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let file_path = arguments
        .get("file_path")
        .and_then(Value::as_str)
        .ok_or("A2aUploadResource: missing file_path")?;
    let dir = arguments.get("path").and_then(Value::as_str).unwrap_or("");
    let bytes = std::fs::read(file_path)
        .map_err(|e| format!("A2aUploadResource: read {file_path}: {e}"))?;
    let file_name = std::path::Path::new(file_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("upload.bin")
        .to_string();

    let form = reqwest::multipart::Form::new()
        .text("author_id", author_id.to_string())
        .text("path", dir.to_string())
        .part("file", reqwest::multipart::Part::bytes(bytes).file_name(file_name));

    let url = format!("{}/square/v1/resources", client.base_url);
    let mut req = reqwest::Client::new().post(url).multipart(form);
    if let Some(t) = &client.token {
        req = req.bearer_auth(t);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("A2aUploadResource: http error: {e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "raw": "non-json response" }));
    if !status.is_success() {
        return Err(format!("A2aUploadResource: HTTP {status}: {body}"));
    }
    Ok(body)
}

/// `A2aDownloadResource` — 下载广场共享资源到本地。
struct DownloadResourceTool {
    client: SquareClient,
}

impl DownloadResourceTool {
    fn new(client: SquareClient) -> Self {
        Self { client }
    }
}

impl AgentTool for DownloadResourceTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "A2aDownloadResource".into(),
            description: Some(
                "Download a shared resource from the Ava Square by relative `path` and save it to \
                 local `save_path` (absolute path). Returns the local save path."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative resource path on the square." },
                    "save_path": { "type": "string", "description": "Absolute local path to save the file to." }
                },
                "required": ["path", "save_path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let client = self.client.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_download_resource(&client, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// `A2aDownloadResource` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_download_resource(client: &SquareClient, arguments: &Value) -> Result<Value, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("A2aDownloadResource: missing path")?;
    let save_path = arguments
        .get("save_path")
        .and_then(Value::as_str)
        .ok_or("A2aDownloadResource: missing save_path")?;
    let path_q = urlencoding::encode(path);
    let url = format!(
        "{}/square/v1/resources/download?path={path_q}",
        client.base_url
    );
    let mut req = reqwest::Client::new().get(url);
    if let Some(t) = &client.token {
        req = req.bearer_auth(t);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("A2aDownloadResource: http error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("A2aDownloadResource: HTTP {}", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("A2aDownloadResource: read body: {e}"))?;
    std::fs::write(save_path, &bytes)
        .map_err(|e| format!("A2aDownloadResource: write {save_path}: {e}"))?;
    Ok(json!({ "saved_to": save_path, "size": bytes.len() }))
}
