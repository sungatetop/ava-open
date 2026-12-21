//! 智能体团队 HTTP 端点（阶段 B：CRUD）。
//!
//! - `GET/POST /v1/agent-teams`：列表 / 创建。
//! - `GET/DELETE /v1/agent-teams/{team_id}`：详情 / 删除。
//! - `GET /v1/agent-teams/available-agents`：可选用作成员的智能体广场列表。

use std::path::PathBuf;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::SharedState;
use ava_harness::transcript::UserPartition;
use ava_server::agent_team::model::{
    CoordMode, MemberPhase, MemberRole, TeamMember, TeamMode, WorkdirMode, generate_member_ids,
};
use ava_server::middleware::Identity;

/// 创建团队请求体。
#[derive(serde::Deserialize)]
pub struct CreateTeamBody {
    pub name: String,
    pub topic: String,
    pub mode: TeamMode,
    #[serde(default)]
    pub coord_mode: CoordMode,
    pub members: Vec<CreateMemberBody>,
    #[serde(default)]
    pub max_turns: usize,
    /// 团队归属工作区路径（缺省 = 当前激活工作区；用户可在创建时切换）。
    #[serde(default)]
    pub workspace_path: Option<String>,
    /// 工作目录模式（缺省 `teams_subdir`；ADR-013 D3）。
    #[serde(default)]
    pub workdir_mode: WorkdirMode,
}

#[derive(serde::Deserialize)]
pub struct CreateMemberBody {
    pub name: String,
    pub role: MemberRole,
    #[serde(default)]
    pub background: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    /// 成员级模型覆盖（ADR-013 D2；空串按未指定处理）。
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub is_leader: bool,
}

/// 读取当前激活工作区（供团队工作空间定位）。
async fn active_ws(state: &SharedState) -> PathBuf {
    state
        .active_workspace()
        .await
        .map(PathBuf::from)
        .unwrap_or_else(|| state.workspace_root.clone())
}

/// 团队归属校验（ADR-008）：团队目录不在当前请求分区即 404。
///
/// 不区分「不存在」与「无权限」，避免跨用户探测团队 id 是否存在。判定只看目录
/// 存在性，不读 `team.json`（避免为校验多一次 IO 与解析失败分支）。
fn ensure_owned(partition: &UserPartition, team_id: &str) -> Result<(), (StatusCode, String)> {
    let dir = partition.root().join("teams").join(team_id);
    if dir.is_dir() {
        Ok(())
    } else {
        Err((StatusCode::NOT_FOUND, format!("团队 {team_id} 不存在")))
    }
}

/// 团队列表分页查询参数（`limit` 缺省返回全部；`search` 按 name/topic 过滤）。
#[derive(Debug, serde::Deserialize)]
pub struct ListTeamsQuery {
    /// 起始偏移（默认 0）。
    #[serde(default)]
    pub offset: usize,
    /// 页大小。
    pub limit: Option<usize>,
    /// 搜索词（可选，按 name/topic 大小写不敏感过滤）。
    pub search: Option<String>,
}

/// GET /v1/agent-teams：列出团队摘要（按创建时间降序，`offset`/`limit` 分页，`search` 过滤）。
pub async fn list_agent_teams(
    State(state): State<SharedState>,
    identity: Identity,
    Query(query): Query<ListTeamsQuery>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let ws = active_ws(&state).await;
    let (teams, total) = state
        .agent_teams
        .list_paged(
            identity.partition(),
            &ws,
            query.offset,
            query.limit,
            query.search.as_deref(),
        )
        .map_err(|e| (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "teams": teams, "total": total })))
}

/// POST /v1/agent-teams：创建团队。
///
/// 团队归属工作区缺省为当前激活工作区，前端可显式指定（用户切换工作空间）；
/// 团队元数据落当前登录用户分区（ADR-008），归属工作区仅决定公共工作空间位置。
pub async fn create_agent_team(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<CreateTeamBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let ws = match body
        .workspace_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(path) => PathBuf::from(path),
        None => active_ws(&state).await,
    };
    // 成员 id 清洗去重（ADR-017 D2）：空名称/纯符号拒绝建团（400）。
    let member_ids = generate_member_ids(body.members.iter().map(|m| m.name.as_str()))
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    let members = body
        .members
        .into_iter()
        .zip(member_ids)
        .map(|(m, member_id)| TeamMember {
            member_id,
            name: m.name,
            role: m.role,
            background: m.background,
            agent_id: m.agent_id,
            model: m.model.filter(|s| !s.trim().is_empty()),
            is_leader: m.is_leader,
            session_id: None,
            phase: MemberPhase::Active,
        })
        .collect();
    let team = state
        .agent_teams
        .create(
            identity.partition(),
            &ws,
            body.name,
            body.topic,
            body.mode,
            body.coord_mode,
            members,
            body.max_turns,
            body.workdir_mode,
        )
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&team).unwrap_or(json!({}))))
}

/// GET /v1/agent-teams/{team_id}：团队详情（定义 + 状态）。
pub async fn get_agent_team(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    let (def, st) = state
        .agent_teams
        .get(identity.partition(), &ws, &team_id)
        .map_err(|e| (axum::http::StatusCode::NOT_FOUND, e))?;
    // 团队工作空间绝对路径（前端 Canvas 打开团队产物用）。
    let workspace_path = state
        .agent_teams
        .workspace_path(identity.partition(), &ws, &team_id);
    Ok(Json(json!({
        "team": def,
        "state": st,
        "workspace_path": workspace_path.to_string_lossy(),
    })))
}

/// DELETE /v1/agent-teams/{team_id}：删除团队。
pub async fn delete_agent_team(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    state
        .agent_teams
        .delete(identity.partition(), &ws, &team_id)
        .await
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /v1/agent-teams/available-agents：可选用作成员的智能体广场列表。
pub async fn available_agents(State(state): State<SharedState>) -> Json<Value> {
    let agents = state.agent_teams.available_agents();
    Json(serde_json::to_value(agents).unwrap_or(json!([])))
}

/// 组队生成请求体。
#[derive(serde::Deserialize)]
pub struct GenerateAgentsBody {
    pub topic: String,
    pub mode: TeamMode,
    #[serde(default)]
    pub count: Option<usize>,
}

/// POST /v1/agent-teams/generate-agents：组队生成（主题 → LLM 生成成员配置，不落盘）。
pub async fn generate_agents(
    State(state): State<SharedState>,
    Json(body): Json<GenerateAgentsBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let agents = state
        .agent_teams
        .generate_members(
            &body.topic,
            body.mode,
            body.count.unwrap_or(ava_server::agent_team::DEFAULT_COUNT),
        )
        .await
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "agents": agents })))
}

/// GET /v1/agent-teams/{team_id}/tasks：团队任务看板。
pub async fn get_team_tasks(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    let tasks = state
        .agent_teams
        .tasks(identity.partition(), &ws, &team_id)
        .map_err(|e| (axum::http::StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(tasks).unwrap_or(json!({}))))
}

/// GET /v1/agent-teams/{team_id}/consensus：团队共识状态。
pub async fn get_team_consensus(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    let consensus = state
        .agent_teams
        .consensus(identity.partition(), &ws, &team_id)
        .map_err(|e| (axum::http::StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(consensus).unwrap_or(json!({}))))
}

/// GET /v1/agent-teams/{team_id}/messages：团队消息流（视角化数据源）。
pub async fn get_team_messages(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    let messages = state
        .agent_teams
        .messages(identity.partition(), &ws, &team_id)
        .map_err(|e| (axum::http::StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(messages).unwrap_or(json!([]))))
}

/// POST /v1/agent-teams/{team_id}/start：启动团队运行。
pub async fn start_agent_team(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    state
        .agent_teams
        // 手动启动固定全员（only=None）；mention 定向启动走 intervene 链路。
        .start(identity.partition(), &ws, &team_id, /*only*/ None)
        .await
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/agent-teams/{team_id}/stop：停止团队运行。
pub async fn stop_agent_team(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    state
        .agent_teams
        .stop(&team_id)
        .await
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// 上帝视角干预请求体。
#[derive(serde::Deserialize)]
pub struct InterventionBody {
    pub text: String,
}

/// 关联用户任务请求体。
#[derive(serde::Deserialize)]
pub struct LinkTodoBody {
    pub todo_id: String,
}

/// POST /v1/agent-teams/{team_id}/tasks/{task_id}/link-todo：关联用户任务。
pub async fn link_team_task_todo(
    State(state): State<SharedState>,
    identity: Identity,
    Path((team_id, task_id)): Path<(String, String)>,
    Json(body): Json<LinkTodoBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    state
        .agent_teams
        .link_task_to_todo(identity.partition(), &ws, &team_id, &task_id, &body.todo_id)
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/agent-teams/{team_id}/tasks/{task_id}/export：导出为自动化任务。
pub async fn export_team_task(
    State(state): State<SharedState>,
    identity: Identity,
    Path((team_id, task_id)): Path<(String, String)>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    let exported_id = state
        .agent_teams
        .export_task(identity.partition(), &ws, &team_id, &task_id)
        .await
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "exported_task_id": exported_id })))
}

/// POST /v1/agent-teams/{team_id}/intervene：用户消息（运行中干预 / 停止态任务
/// 消息，停止态按 mention 定向自动启动）。
pub async fn intervene_agent_team(
    State(state): State<SharedState>,
    identity: Identity,
    Path(team_id): Path<String>,
    Json(body): Json<InterventionBody>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    ensure_owned(identity.partition(), &team_id)?;
    let ws = active_ws(&state).await;
    state
        .agent_teams
        .send_intervention(identity.partition(), &ws, &team_id, &body.text)
        .await
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /ws/agent-teams/{team_id}：升级 WS，订阅团队事件流。
pub async fn agent_team_ws_upgrade(
    State(state): State<SharedState>,
    Path(team_id): Path<String>,
    ws: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    // 回显 subprotocol（浏览器握手契约，见 session_ws_upgrade 注释）。
    ws.protocols(["ava"])
        .on_upgrade(move |socket| handle_team_ws(socket, state, team_id))
}

/// 团队 WS 事件推送循环。
async fn handle_team_ws(socket: axum::extract::ws::WebSocket, state: SharedState, team_id: String) {
    use futures_util::{SinkExt, StreamExt};
    let (mut sender, mut _receiver) = socket.split();
    let mut rx = state.agent_teams.subscribe_team_events(&team_id).await;
    loop {
        match rx.recv().await {
            Ok(event) => {
                let payload = serde_json::to_string(&event).unwrap_or_else(|_| "{}".into());
                if sender
                    .send(axum::extract::ws::Message::Text(payload.into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                // 广播缓冲溢出丢帧：不能静默丢弃——向前端下发 resync 通知
                // （SessionEvent::Notice，与常规事件同 wire 形态），由前端全量
                // 重拉团队详情自愈（transcript 为事实源），覆盖丢失的 delta 区间。
                tracing::warn!(team = %team_id, lost = n, "团队事件订阅滞后，下发 resync 通知");
                let notice = ava_server::session_run::SessionEvent::Notice {
                    kind: "team_member_resync".into(),
                    text: format!("订阅滞后，丢失 {n} 条事件"),
                    uuid: ava_harness::transcript::next_uuid(),
                    usage: None,
                };
                let payload = serde_json::to_string(&notice).unwrap_or_else(|_| "{}".into());
                if sender
                    .send(axum::extract::ws::Message::Text(payload.into()))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}
