//! Goal 目标端点（`/v1/goal`）：服务层单入口（CAS → 门禁 → append）。
//!
//! 目标状态权威 = 会话绑定 transcript 的 v:2 事件流，所有命令经
//! `ava_harness::transcript::goal_service` 收敛（对齐 dsh command-goal：CAS 乐观并发 +
//! 迁移白名单门禁 + 单次 append）。`session_id` 必填（目标按会话隔离），
//! 未知会话 → 404；`ref` 为 CAS 期望引用（提供时与当前不符 → 409）。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_harness::transcript::goal::{GoalOp, GoalPhase, GoalRef, GoalSnapshot, GoalStore, MAX_GOAL_ROUNDS_DEFAULT};
use ava_harness::transcript::UserPartition;

use crate::SharedState;
use ava_harness::transcript::goal_service::{self, GoalCommandError, GoalCommandOutcome};
use ava_server::middleware::Identity;

/// 查询参数：`session_id` 必填（缺失由 axum 反序列化 400）；`ref` 为 CAS 期望
/// 引用（URL query 不支持嵌套结构，按 JSON 字符串手动解析）。
#[derive(Deserialize)]
pub struct GoalQuery {
    session_id: String,
    #[serde(rename = "ref")]
    expected_ref: Option<String>,
}

/// 解析 query 中的 `ref`（JSON 形式 [`GoalRef`]）。
fn parse_expected_ref(raw: Option<&str>) -> Result<Option<GoalRef>, (StatusCode, String)> {
    match raw {
        None | Some("") => Ok(None),
        Some(raw) => serde_json::from_str(raw)
            .map(Some)
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid goal ref: {e}"))),
    }
}

/// 按会话绑定构造目标存储（未知会话 → 404；goal 权威流随会话 transcript 落盘）。
fn session_store(
    state: &SharedState,
    partition: &UserPartition,
    session_id: &str,
) -> Result<GoalStore, (StatusCode, String)> {
    match state.sessions.session_workspace(partition, session_id) {
        Some(ws) => Ok(GoalStore::new_in(partition, &ws, Some(session_id))),
        None => Err((StatusCode::NOT_FOUND, format!("unknown session `{session_id}`"))),
    }
}

/// 目标请求体（POST）。
#[derive(Deserialize)]
pub struct GoalAction {
    /// 设置/替换目标文案（新建目标；对已完成目标覆盖开启新一轮）。
    objective: Option<String>,
    /// 对已有目标执行的状态迁移：pause / resume / complete（「继续目标」为
    /// 独立续跑入口，Phase 3 落地，不再走 command）。
    command: Option<String>,
    /// 编辑模式：仅替换目标文案，保留相位与轮次。
    #[serde(default)]
    edit: bool,
    /// 新建目标的轮次上限（缺省 256）。
    max_goal_rounds: Option<u32>,
    /// CAS 期望引用：提供时与当前目标不符 → 409（并发修改拒绝）。
    #[serde(rename = "ref")]
    expected_ref: Option<GoalRef>,
}

/// 快照响应（`{ok, goal, ref}`；ref 为前端下次 CAS 的锚点）。
fn goal_response(goal: &GoalSnapshot) -> Value {
    json!({ "ok": true, "goal": json!(goal), "ref": json!(goal.goal_ref()) })
}

/// 已清除响应（goal 与 ref 均为 null）。
fn goal_cleared_response() -> Value {
    json!({ "ok": true, "goal": null, "ref": null })
}

/// 服务层错误 → HTTP 状态码（NoGoal/StaleRef{None} → 404，业务门禁 → 409，
/// 参数 → 400，存储 → 500）。
fn goal_http_error(err: GoalCommandError) -> (StatusCode, String) {
    match err {
        GoalCommandError::NoGoal => (StatusCode::NOT_FOUND, "no active goal found".into()),
        GoalCommandError::StaleRef { current: Some(current) } => (
            StatusCode::CONFLICT,
            format!(
                "goal was modified concurrently (current revision {}); reload and retry",
                current.revision
            ),
        ),
        GoalCommandError::StaleRef { current: None } => {
            (StatusCode::NOT_FOUND, "goal no longer exists".into())
        }
        GoalCommandError::AlreadyExists { current } => (
            StatusCode::CONFLICT,
            format!(
                "a goal already exists (`{}`); edit it, or complete/clear it first",
                current.objective
            ),
        ),
        GoalCommandError::InvalidTransition { op, from } => {
            if op == GoalOp::Edit && from == GoalPhase::Complete {
                (
                    StatusCode::CONFLICT,
                    "cannot edit a completed goal; set a new objective to start a fresh round".into(),
                )
            } else {
                (
                    StatusCode::CONFLICT,
                    format!("goal cannot transition via `{}` from {}", op.as_str(), from.label()),
                )
            }
        }
        GoalCommandError::ResumeExhausted { rounds, max } => (
            StatusCode::CONFLICT,
            format!(
                "goal rounds exhausted ({rounds}/{max}); edit the objective to start a fresh round"
            ),
        ),
        GoalCommandError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
        GoalCommandError::Store(err) => {
            (StatusCode::INTERNAL_SERVER_ERROR, format!("goal store: {err}"))
        }
    }
}

/// `GET /v1/goal` — 当前目标快照（无目标返回 `goal: null`）。
pub async fn get_goal(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<GoalQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let store = session_store(&state, identity.partition(), &q.session_id)?;
    match goal_service::goal_view(&store).map_err(goal_http_error)? {
        Some(goal) => Ok(Json(goal_response(&goal))),
        None => Ok(Json(goal_cleared_response())),
    }
}

/// `POST /v1/goal` — 新建/编辑目标或对已有目标执行状态迁移（单入口 CAS）。
pub async fn set_goal(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<GoalQuery>,
    Json(body): Json<GoalAction>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let store = session_store(&state, identity.partition(), &q.session_id)?;
    let expected = body.expected_ref.as_ref();

    let outcome: GoalCommandOutcome = if let Some(objective) = body.objective.as_deref() {
        if body.edit {
            goal_service::edit_goal(&store, objective, expected)
        } else {
            let max = body.max_goal_rounds.unwrap_or(MAX_GOAL_ROUNDS_DEFAULT);
            goal_service::create_goal(&store, objective, max, expected)
        }
    } else if let Some(command) = body.command.as_deref() {
        match command {
            "pause" => goal_service::pause_goal(&store, expected),
            "resume" => goal_service::resume_goal(&store, expected),
            "complete" => goal_service::complete_goal(&store, expected),
            other => Err(GoalCommandError::BadRequest(format!(
                "unknown goal command `{other}` (expected pause/resume/complete)"
            ))),
        }
    } else {
        return Err((
            StatusCode::BAD_REQUEST,
            "provide `objective` to set a goal or `command` to transition state".into(),
        ));
    }
    .map_err(goal_http_error)?;

    let goal = match &outcome {
        GoalCommandOutcome::Updated(goal) => goal,
        GoalCommandOutcome::Cleared => return Ok(Json(goal_cleared_response())),
    };
    // 暂停立即生效：中断进行中的回合（与聊天停止按钮同源 cancel_run），
    // 否则 agent 会继续跑到回合结束，「暂停」名不副实。
    if body.command.as_deref() == Some("pause") {
        if let Err(e) = state
            .sessions
            .interrupt(identity.partition(), &q.session_id)
            .await
        {
            tracing::warn!(session = %q.session_id, "goal 暂停时中断回合失败: {e}");
        }
    }
    // 广播目标快照，供前端 goalStore 实时刷新。
    state.sessions.broadcast_goal(json!(goal).to_string()).await;
    // 恢复为 active：引擎空闲则自动拉起 goal 续跑轮（独立请求序列）；拉起
    // 失败（未知会话/无事件通道）仅记录日志，不影响本次迁移结果。
    if body.command.as_deref() == Some("resume") {
        if let Err(e) = state
            .sessions
            .resume_goal_continuation(identity.partition(), &q.session_id)
            .await
        {
            tracing::warn!(session = %q.session_id, "goal 恢复后自动续跑拉起失败: {e}");
        }
    }
    Ok(Json(goal_response(goal)))
}

/// `DELETE /v1/goal` — 清除当前目标（tombstone 落盘；无目标 → 404）。
pub async fn clear_goal(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<GoalQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let expected_ref = parse_expected_ref(q.expected_ref.as_deref())?;
    let store = session_store(&state, identity.partition(), &q.session_id)?;
    goal_service::clear_goal(&store, expected_ref.as_ref()).map_err(goal_http_error)?;
    // 广播清除，供前端 goalStore 置空。
    state.sessions.broadcast_goal("null".into()).await;
    Ok(Json(goal_cleared_response()))
}
