//! Goal 目标状态端点（`/v1/goal`）。
//!
//! 复用 `ava_harness::transcript::goal::{GoalState, GoalStore}` 的唯一权威状态机，按
//! 当前工作区解析 `goal.json`，供前端 `/goal` 指令与状态展示读写目标状态。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

use ava_harness::transcript::goal::{GoalState, GoalStatus, GoalStore};

use crate::SharedState;
use ava_server::middleware::Identity;

/// 目标文案长度上限（与 ava-cli 对齐）。
const MAX_GOAL_LEN: usize = 4000;

/// 可选查询参数：`session_id` 用于按会话隔离 goal。
#[derive(Deserialize, Default)]
pub struct GoalQuery {
    session_id: Option<String>,
}

/// 按工作区（+ 可选会话）构造目标存储。
///
/// 提供 `session_id` 时**优先按会话绑定工作区解析**（与 goal 续跑
/// 计账同一来源，`SessionService::session_workspace`），避免用户切换活跃工作区后
/// goal 读写分叉到另一份 `goal.json`；会话未知回退活跃工作区。缺省（工作区级
/// goal）使用活跃工作空间（`/v1/workspaces/active`），再回退边车 current_dir。
async fn store(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    session_id: Option<&str>,
) -> GoalStore {
    if let Some(sid) = session_id {
        if let Some(ws) = state.sessions.session_workspace(partition, sid) {
            return GoalStore::new_in(partition, &ws, Some(sid));
        }
    }
    let ws = state
        .active_workspace()
        .await
        .map(PathBuf::from)
        .unwrap_or_else(|| state.workspace_root.clone());
    GoalStore::new_in(partition, &ws, session_id)
}

/// 目标请求体（POST）。
#[derive(serde::Deserialize)]
pub struct GoalAction {
    /// 设置/替换目标文案（提供即新建目标）。
    objective: Option<String>,
    /// 可选 token 预算。
    token_budget: Option<u64>,
    /// 对已有目标执行的状态迁移：pause / resume / complete / continue。
    command: Option<String>,
    /// 编辑模式：仅替换目标文案/预算，保留现有状态与计账（tokens/turns/耗时）。
    #[serde(default)]
    edit: bool,
}

/// `GET /v1/goal` — 返回当前目标状态（无目标返回 `goal: null`）。
pub async fn get_goal(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<GoalQuery>,
) -> Json<Value> {
    match store(&state, identity.partition(), q.session_id.as_deref())
        .await
        .load()
    {
        Some(goal) => Json(json!({ "goal": json!(goal) })),
        None => Json(json!({ "goal": null })),
    }
}

/// `POST /v1/goal` — 新建/替换目标或对已有目标执行状态迁移。
pub async fn set_goal(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<GoalQuery>,
    Json(body): Json<GoalAction>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let store = store(&state, identity.partition(), q.session_id.as_deref()).await;
    let mut goal = match store.load() {
        Some(g) => g,
        // 对不存在的目标执行状态迁移：报错而非静默创建空目标（对不存在的 goal 无效）。
        None if body.objective.is_none() => {
            return Err((StatusCode::NOT_FOUND, "no active goal found".into()));
        }
        None => GoalState::new(String::new(), None),
    };
    // 恢复/继续成功后自动拉起续跑的会话（None = 不拉起）。
    let mut auto_continue_sid: Option<String> = None;

    // 1) 若提供了 objective，则替换/新建目标。
    if let Some(objective) = body.objective {
        let objective = objective.trim();
        if objective.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "goal objective must not be empty".into(),
            ));
        }
        if objective.len() > MAX_GOAL_LEN {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "goal objective is too long ({} chars; limit {MAX_GOAL_LEN})",
                    objective.len()
                ),
            ));
        }
        if body.edit {
            // 编辑模式：仅替换文案/预算，保留现有状态、计账与轮次。
            let was_budget_limited = goal.status == GoalStatus::BudgetLimited;
            if !goal.edit(objective.to_string(), body.token_budget) {
                return Err((
                    StatusCode::CONFLICT,
                    "cannot edit a completed goal; use a new objective instead".into(),
                ));
            }
            // 提额复活（budget_limited → active）：与 resume/continue 同语义，
            // 引擎空闲则自动拉起续跑，避免 GoalBar「提高预算以继续」后 agent 不再拉起。
            if was_budget_limited && goal.status == GoalStatus::Active {
                auto_continue_sid = q.session_id.clone();
            }
        } else {
            // 新建/替换目标。
            goal = GoalState::new(objective.to_string(), body.token_budget);
        }
    } else if let Some(command) = body.command {
        // 2) 对已有目标执行状态迁移。
        let ok = match command.as_str() {
            "pause" => goal.pause(),
            "resume" => goal.resume(),
            "complete" => goal.complete(),
            "continue" => goal.continue_suspended(),
            other => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "unknown goal command `{other}` (expected pause/resume/complete/continue)"
                    ),
                ))
            }
        };
        if !ok {
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "goal cannot transition via `{command}` from {}",
                    goal.status.label()
                ),
            ));
        }
        // 暂停需立即生效：中断正在进行的回合（与聊天停止按钮同源 cancel_run），
        // 否则 agent 会继续跑到回合结束，「暂停」名不副实。工作区级 goal
        // （无 session_id）无法定位引擎，静默跳过。
        if command == "pause" {
            if let Some(sid) = q.session_id.as_deref() {
                if let Err(e) = state.sessions.interrupt(sid).await {
                    tracing::warn!(session = %sid, "goal 暂停时中断回合失败: {e}");
                }
            }
        }
        // resume / continue 都会把目标转为 active：若引擎空闲则自动拉起续跑，
        // 语义与回合边界的自动续跑一致（无需用户再发消息）。工作区级 goal
        // （无 session_id）无法定位引擎，静默跳过。
        if matches!(command.as_str(), "resume" | "continue") {
            auto_continue_sid = q.session_id.clone();
        }
    } else {
        return Err((
            StatusCode::BAD_REQUEST,
            "provide `objective` to set a goal or `command` to transition state".into(),
        ));
    }

    store
        .save(&goal)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("save goal: {e}")))?;
    // 广播 goal 状态变更，供前端 goalStore 实时刷新。
    state.sessions.broadcast_goal(json!(goal).to_string()).await;
    // 目标已落盘为 active：引擎空闲则自动注入 continuation 拉起续跑；
    // 拉起失败（未知会话/无事件通道）仅记录日志，不影响本次迁移结果。
    if let Some(sid) = auto_continue_sid {
        if let Err(e) = state
            .sessions
            .resume_goal_continuation(identity.partition(), &sid)
            .await
        {
            tracing::warn!(session = %sid, "goal 恢复后自动续跑拉起失败: {e}");
        }
    }
    Ok(Json(json!({ "ok": true, "goal": json!(goal) })))
}

/// `DELETE /v1/goal` — 清除当前目标。
pub async fn clear_goal(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<GoalQuery>,
) -> Json<Value> {
    store(&state, identity.partition(), q.session_id.as_deref())
        .await
        .clear()
        .map_err(|e| eprintln!("clear goal: {e}"))
        .ok();
    // 广播清除，供前端 goalStore 置空。
    state.sessions.broadcast_goal("null".into()).await;
    Json(json!({ "ok": true }))
}
