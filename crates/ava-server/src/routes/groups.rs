//! 群聊（多实例同事群聊）HTTP 端点：前端 ↔ 本实例 ava-server。
//!
//! 本服务是 square 群聊服务端的客户端代理：群目录权威在 square，本实例
//! 按登录用户分区维护本地镜像（`<分区根>/groups/`，见
//! [`crate::group_chat::GroupChatService`]）供低延迟读写。
//! 实时更新经 `/ws/events` 推送 `group_message` / `group_event` /
//! `group_invitation` / `groups_changed` 事件。
//!
//! 端点（设计文档 §6.1，P0-1 文字群聊范围）：
//! - `GET    /v1/groups`                       我的群列表（含待处理邀请）
//! - `POST   /v1/groups`                       建群并邀请成员
//! - `GET    /v1/groups/:id`                   群详情 + 成员（回源 square）
//! - `POST   /v1/groups/:id/members`           追加成员（群主邀请）
//! - `POST   /v1/groups/:id/accept`            接受邀请
//! - `POST   /v1/groups/:id/decline`           拒绝邀请
//! - `POST   /v1/groups/:id/leave`             退出群聊
//! - `POST   /v1/groups/:id/dissolve`          解散群（群主）
//! - `GET    /v1/groups/:id/messages`          消息镜像分页
//! - `POST   /v1/groups/:id/messages`          发送文本消息
//! - `POST   /v1/groups/:id/read`              标记已读
//! - `PUT    /v1/groups/:id/settings`          回复策略

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_server::middleware::Identity;

use crate::SharedState;

/// `GET /v1/groups`：我的群列表（镜像快照，含待处理邀请）。
pub async fn list_groups(
    State(state): State<SharedState>,
    identity: Identity,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let chat = state.group_chat()?;
    let groups = chat.list_groups(identity.partition());
    Ok(Json(json!({ "groups": groups, "count": groups.len() })))
}

#[derive(Deserialize)]
pub struct CreateGroupBody {
    pub name: String,
    #[serde(default)]
    pub member_instance_ids: Vec<String>,
}

/// `POST /v1/groups`：建群 `{name, member_instance_ids[]}`。
pub async fn create_group(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<CreateGroupBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let mirror = state
        .group_chat()?
        .create_group(identity.partition(), &body.name, &body.member_instance_ids)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success", "group": mirror })))
}

#[derive(Deserialize)]
pub struct AddMembersBody {
    /// 新增成员的广场实例 id 列表（不含已有成员与本实例）。
    #[serde(default)]
    pub member_instance_ids: Vec<String>,
}

/// `POST /v1/groups/:id/members`：追加成员（群主邀请；square upsert Invited）。
pub async fn add_members(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<AddMembersBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let mirror = state
        .group_chat()?
        .add_members(identity.partition(), &id, &body.member_instance_ids)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success", "group": mirror })))
}

/// `GET /v1/groups/:id`：群详情 + 成员清单（回源 square 刷新镜像）。
pub async fn get_group(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let mirror = state
        .group_chat()?
        .members(identity.partition(), &id)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "group": mirror })))
}

/// `POST /v1/groups/:id/accept`：接受邀请（订阅 + 加入事件 + 历史补齐）。
pub async fn accept_invite(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let mirror = state
        .group_chat()?
        .accept(identity.partition(), &id)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success", "group": mirror })))
}

/// `POST /v1/groups/:id/decline`：拒绝邀请。
pub async fn decline_invite(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    state
        .group_chat()?
        .decline(identity.partition(), &id)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success" })))
}

/// `POST /v1/groups/:id/leave`：退出群聊。
pub async fn leave_group(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    state
        .group_chat()?
        .leave(identity.partition(), &id)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success" })))
}

/// `POST /v1/groups/:id/dissolve`：解散群（群主）。
pub async fn dissolve_group(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    state
        .group_chat()?
        .dissolve(identity.partition(), &id)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success" })))
}

#[derive(Deserialize)]
pub struct ListMessagesParams {
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /v1/groups/:id/messages?before=&limit=`：消息镜像分页（升序）。
pub async fn list_messages(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Query(params): Query<ListMessagesParams>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let limit = params.limit.unwrap_or(100).min(500);
    let messages =
        state
            .group_chat()?
            .messages(identity.partition(), &id, limit, params.before.as_deref());
    Ok(Json(
        json!({ "messages": messages, "count": messages.len() }),
    ))
}

#[derive(Deserialize)]
pub struct SendMessageBody {
    pub content: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    /// 附件元数据数组（`{"path","name","size","kind"}`，kind=image|file），
    /// 文件先经 `POST /v1/groups/:id/files` 上传到群资源区。
    #[serde(default)]
    pub attachments: Vec<Value>,
}

/// `POST /v1/groups/:id/messages`：发送消息（真人发言，`sender_role=user`，可带附件）。
pub async fn send_message(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let message = state
        .group_chat()?
        .send_message(
            identity.partition(),
            &id,
            "user",
            &body.content,
            &body.mentions,
            body.reply_to.as_deref(),
            &body.attachments,
        )
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success", "message": message })))
}

/// `POST /v1/groups/:id/read`：标记已读（未读清零）。
pub async fn mark_read(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let mirror = state
        .group_chat()?
        .mark_read(identity.partition(), &id)
        .ok_or((
            axum::http::StatusCode::NOT_FOUND,
            format!("group '{id}' not found"),
        ))?;
    Ok(Json(json!({ "status": "success", "group": mirror })))
}

#[derive(Deserialize)]
pub struct GroupSettingsBody {
    /// 回复策略：`mention_only` | `smart` | `mute`。
    pub policy: String,
}

/// `PUT /v1/groups/:id/settings`：本实例在该群的回复策略。
pub async fn update_settings(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<GroupSettingsBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let mirror = state
        .group_chat()?
        .set_policy(identity.partition(), &id, &body.policy)
        .map_err(bad_request)?;
    Ok(Json(json!({ "status": "success", "group": mirror })))
}

// ---- 群资源区（square `groups/<gid>/` 目录约定，Agent 工具与前端共用） ----

/// 校验群存在且本实例已加入（群资源区仅对成员开放）。
fn ensure_joined(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    id: &str,
) -> Result<(), (axum::http::StatusCode, String)> {
    let chat = state.group_chat()?;
    let mirror = chat
        .store_in(partition)
        .get(id)
        .ok_or_else(|| bad_request(format!("group '{id}' not found")))?;
    if mirror.my_status != "Joined" {
        return Err(bad_request("join the group before accessing files".into()));
    }
    Ok(())
}

/// `GET /v1/groups/:id/files`：群资源区文件清单（square 目录回源）。
pub async fn list_files(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_joined(&state, identity.partition(), &id)?;
    let chat = state.group_chat()?;
    let folder = format!("groups/{id}");
    let files = chat
        .square_ref()
        .list_resources(&folder)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                format!("square list: {e}"),
            )
        })?;
    Ok(Json(json!({ "files": files, "count": files.len() })))
}

/// `POST /v1/groups/:id/files`：上传文件（raw body，文件名经 `X-File-Name` 头，URL 编码）。
pub async fn upload_file(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    bytes: axum::body::Bytes,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_joined(&state, identity.partition(), &id)?;
    let raw_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| bad_request("missing 'X-File-Name' header".into()))?;
    let name = urlencoding::decode(raw_name)
        .map(std::borrow::Cow::into_owned)
        .map_err(|e| bad_request(format!("bad 'X-File-Name': {e}")))?;
    // 只取 basename，拒绝路径分隔符与父目录逃逸。
    let name = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_string();
    if name.is_empty() || name == "." || name == ".." {
        return Err(bad_request("invalid file name".into()));
    }
    let chat = state.group_chat()?;
    let folder = format!("groups/{id}");
    let file = chat
        .square_ref()
        .upload_resource(chat.agent_id(), &folder, &name, bytes.to_vec())
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                format!("square upload: {e}"),
            )
        })?;
    // 广播文件变动，其它成员实例的前端据此刷新群文件面板。
    chat.notify_file_changed(&id, &name).await;
    Ok(Json(json!({ "status": "success", "file": file })))
}

/// `GET /v1/groups/:id/workspace`：拉取同步群资源本地镜像，返回镜像目录绝对路径。
/// Canvas 文件工作台以该路径为 `workspace_path`，复用通用文件树/编辑器能力；
/// 镜像内的写入经 `/v1/files/*` 钩子写透回传 square（见 `group_workspace`）。
pub async fn workspace(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_joined(&state, identity.partition(), &id)?;
    let chat = state.group_chat()?;
    let path = ava_server::group_workspace::sync_workspace(chat, &id)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                format!("group workspace sync: {e}"),
            )
        })?;
    Ok(Json(json!({ "path": path.to_string_lossy() })))
}

/// `GET /v1/groups/:id/files/download?path=...`：代理下载群文件
/// （square 与前端跨域，须由本实例中转；路径必须属于该群目录）。
pub async fn download_file(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<axum::response::Response, (axum::http::StatusCode, String)> {
    ensure_joined(&state, identity.partition(), &id)?;
    let path = q
        .get("path")
        .ok_or_else(|| bad_request("missing 'path' query".into()))?;
    let prefix = format!("groups/{id}/");
    if !path.starts_with(&prefix) || path.contains("..") {
        return Err(bad_request(format!(
            "path '{path}' does not belong to this group"
        )));
    }
    let chat = state.group_chat()?;
    let bytes = chat
        .square_ref()
        .download_resource(path)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                format!("square download: {e}"),
            )
        })?;
    let name = path.rsplit('/').next().unwrap_or("file");
    let disposition = format!(
        "attachment; filename=\"file\"; filename*=UTF-8''{}",
        urlencoding::encode(name)
    );
    axum::response::Response::builder()
        .status(axum::http::StatusCode::OK)
        .header(axum::http::header::CONTENT_TYPE, "application/octet-stream")
        .header(axum::http::header::CONTENT_DISPOSITION, disposition)
        .header(axum::http::header::CONTENT_LENGTH, bytes.len())
        .body(axum::body::Body::from(bytes))
        .map_err(|e| {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("build response: {e}"),
            )
        })
}

fn bad_request(message: String) -> (axum::http::StatusCode, String) {
    (axum::http::StatusCode::BAD_REQUEST, message)
}
