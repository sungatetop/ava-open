//! 自动化任务 / 插件 / 多工作空间端点。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_server::middleware::Identity;
use ava_server::tasks::{TaskInput, TaskSource};

use crate::SharedState;

/// GET /v1/tasks：列出所有自动化任务。
pub async fn list_tasks(State(state): State<SharedState>) -> Json<Value> {
    let tasks = state.tasks.list_tasks().await;
    Json(serde_json::to_value(tasks).unwrap_or(json!([])))
}

/// POST /v1/tasks：创建自动化任务。
pub async fn create_task(
    State(state): State<SharedState>,
    Json(input): Json<TaskInput>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = state
        .tasks
        .add_task(input)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "id": id })))
}

/// PATCH /v1/tasks/{id}：更新自动化任务。
pub async fn update_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(input): Json<TaskInput>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state.tasks.update_task(&id, input).await.map_err(|e| {
        let code = if e.contains("未知任务") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        (code, e)
    })?;
    Ok(Json(json!({ "ok": true })))
}

/// DELETE /v1/tasks/{id}：删除自动化任务。
pub async fn delete_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let removed = state
        .tasks
        .remove_task(&id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !removed {
        return Err((StatusCode::NOT_FOUND, format!("未知任务: {id}")));
    }
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/tasks/{id}/toggle：启停任务。
pub async fn toggle_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let enabled = body
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    state.tasks.toggle_task(&id, enabled).await.map_err(|e| {
        let code = if e.contains("未知任务") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        (code, e)
    })?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/tasks/{id}/run：立即执行一次。
pub async fn run_task_now(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let task = state
        .tasks
        .get(&id)
        .ok_or((StatusCode::NOT_FOUND, format!("未知任务: {id}")))?;
    // butler 自设任务是信件型触发（无 task 会话执行生命周期），不支持手动立即执行。
    if task.source == TaskSource::Butler {
        return Err((
            StatusCode::BAD_REQUEST,
            "管家自设任务不支持立即执行".to_string(),
        ));
    }
    // 原子占位（进程内运行集合），防止与调度器并发重复执行。
    if !state.tasks.try_begin_run(&id) {
        return Err((StatusCode::BAD_REQUEST, "任务正在运行中".to_string()));
    }
    // 标记运行开始（记录 last_run、置 Running、计算下次）。
    if let Err(e) = state
        .tasks
        .mark_task_run_started(&id, chrono::Utc::now())
        .await
    {
        state.tasks.release_run(&id);
        return Err((StatusCode::BAD_REQUEST, e));
    }
    state.tasks.inc_active();
    // 广播 sessions_changed：任务会话即时出现在前端侧边栏。
    let events = state.channels.event_sender();
    let _ = events.send(serde_json::json!({ "type": "sessions_changed" }));

    ava_server::tasks::spawn_task_execution(
        task,
        Arc::clone(&state.sessions),
        Arc::clone(&state.tasks),
        events,
        identity.partition().as_ref().clone(),
    );
    Ok(Json(json!({ "ok": true })))
}

// ---- 插件（Plugin）端点 ----

/// 插件集合变更后同步插件技能目录到技能扫描范围（启用插件的 `skills/` 进入
/// 技能目录分节与 Skill 工具）。
fn sync_plugin_skill_dirs(state: &SharedState) {
    state
        .skills
        .set_plugin_dirs(state.plugins.enabled_plugin_skill_dirs());
}

pub async fn list_plugins(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({ "plugins": state.plugins.list() }))
}

pub async fn list_builtin_plugins(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({ "plugins": state.plugins.list_builtin() }))
}

pub async fn get_plugin(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .plugins
        .get(&id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown plugin: {id}")))
        .and_then(|p| {
            serde_json::to_value(p).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .map(Json)
}

pub async fn install_plugin(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let source_path = body
        .get("sourcePath")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("global");
    if source_path.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "sourcePath is required".to_string(),
        ));
    }
    let info = state
        .plugins
        .install(std::path::Path::new(source_path), scope)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    sync_plugin_skill_dirs(&state);
    serde_json::to_value(info)
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub async fn install_builtin_plugin(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("global");
    let info = state
        .plugins
        .install_builtin(name, scope)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    sync_plugin_skill_dirs(&state);
    serde_json::to_value(info)
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub async fn set_plugin_enabled(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let enabled = body
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    state
        .plugins
        .set_enabled(&id, enabled)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    sync_plugin_skill_dirs(&state);
    Ok(Json(json!({ "ok": true, "id": id, "enabled": enabled })))
}

pub async fn delete_plugin(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .plugins
        .uninstall(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    sync_plugin_skill_dirs(&state);
    Ok(Json(json!({ "ok": true })))
}

pub async fn get_plugin_document(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .plugins
        .read_document(&id)
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("plugin document not found: {id}"),
            )
        })
        .map(|doc| Json(json!({ "content": doc })))
}

pub async fn get_plugin_config(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Json<Value> {
    Json(json!({ "config": state.plugins.get_config(&id) }))
}

pub async fn set_plugin_config(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let config = body.get("config").cloned().unwrap_or_else(|| body.clone());
    state
        .plugins
        .set_config(&id, config)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

// ---- 多工作空间端点 ----

/// GET /v1/workspaces：列出所有已注册工作空间。
pub async fn list_workspaces(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let workspaces = state.workspaces.list(identity.partition());
    Json(serde_json::to_value(workspaces).unwrap_or(json!([])))
}

/// POST /v1/workspaces：注册工作空间。
pub async fn register_workspace(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let path = body
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing path".to_string()))?;
    let info = state
        .workspaces
        .register(identity.partition(), path)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(
        serde_json::to_value(info).unwrap_or(json!({ "ok": true })),
    ))
}

/// DELETE /v1/workspaces/{id}：移除工作空间，其下会话**归档**（不物理删除）。
///
/// 侧边栏工作区分组由会话按 `workspace_id` 派生（仅删注册记录会残留分组，
/// 标签回退为路径目录名继续显示）；故先归档其下会话，再删注册记录。
///
/// 归档而非删除（对齐 dsh 两段式，与用户删除会话同一语义）：移除工作空间是
/// 一次范围较大的操作，误操作代价高；归档后会话从主列表隐藏、分组随之消失，
/// 但 transcript 完整保留，可在「设置 → 历史归档」恢复或显式彻底删除。
///
/// 运行中会话先中断再归档（`archive` 拒绝忙碌会话）：移除工作空间是用户显式
/// 确认，无需再要求逐个停止。
pub async fn remove_workspace(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    for s in state.sessions.list_all(identity.partition()).await {
        if s.workspace_id != id || s.archived_at.is_some() {
            continue;
        }
        if state.sessions.is_session_busy(&s.id).is_some() {
            let _ = state.sessions.interrupt(identity.partition(), &s.id).await;
        }
        state
            .sessions
            .archive(identity.partition(), &s.id)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    // 注册记录可能本就缺失（脏数据）：会话已归档即视为成功，幂等返回 ok。
    state
        .workspaces
        .remove(identity.partition(), &id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// PUT /v1/workspaces/{id}/name：重命名工作空间显示名（仅注册表 `name`，不动目录）。
pub async fn rename_workspace(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing name".to_string()))?;
    let info = state
        .workspaces
        .rename(identity.partition(), &id, name)
        .map_err(|e| {
            let code = if e.contains("未知工作空间") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            (code, e)
        })?;
    Ok(Json(
        serde_json::to_value(info).unwrap_or(json!({ "ok": true })),
    ))
}

/// GET /v1/workspaces/active：读取当前激活工作空间（渠道入站会话归属）。
pub async fn get_active_workspace(State(state): State<SharedState>) -> Json<Value> {
    let path = state.active_workspace().await;
    Json(json!({ "path": path }))
}

/// PUT /v1/workspaces/active：设置当前激活工作空间路径并持久化。
/// 前端在切换/初始化工作空间时上报，渠道入站新会话将归属该工作空间。
pub async fn set_active_workspace(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Json<Value> {
    let path = body.get("path").and_then(|v| v.as_str());
    state.set_active_workspace(path, identity.partition()).await;
    Json(json!({ "ok": true, "path": path }))
}
