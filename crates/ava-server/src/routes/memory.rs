//! 记忆（Memory）端点：按 `scope` 参数选择记忆库——
//! - `project`（缺省）：按 `AppState.active_workspace` 解析 per-workspace 库
//!   （M3/Q1，与技能等「跟随激活工作区」语义对齐；无 active workspace 时不做
//!   启动根兜底——list 返回空，写删返回明确错误）。
//! - `system`：全局库 `<data_dir>/memory/`，跨工作区共享，与工作区无关。

use std::collections::HashMap;
use std::path::Path as StdPath;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_harness::memory::MemoryStore;

use crate::SharedState;
use ava_server::memory::MemoryScope;
use ava_server::middleware::Identity;

/// 按请求 scope 解析记忆库（写删读路径共用）。
async fn memory_store(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    scope: MemoryScope,
) -> Result<MemoryStore, String> {
    match scope {
        MemoryScope::System => state
            .memory
            .store_global(partition)
            .map_err(|e| e.to_string()),
        MemoryScope::Project => {
            let ws = state
                .active_workspace()
                .await
                .ok_or("no active workspace")?;
            state
                .memory
                .store_for(partition, StdPath::new(&ws))
                .map_err(|e| e.to_string())
        }
    }
}

/// 从 query 解析 scope（缺省 project，向后兼容）。
fn request_scope(query: &HashMap<String, String>) -> MemoryScope {
    MemoryScope::parse(query.get("scope").map(String::as_str))
}

/// GET /v1/memory/status：记忆流水线最近一次运行状态（UX 评审 P1-4）。
/// 设置页「记忆」卡片读取，展示上次提取时间/状态/跳过原因；`no_model` 状态
/// 时前端内嵌「设置默认模型以启用」引导。按当前登录用户过滤快照。
pub async fn memory_status(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let uid = identity.partition().uid().unwrap_or("").to_string();
    match state.memory_pipeline.status(&uid) {
        Some(status) => Json(serde_json::to_value(status).unwrap_or_else(|_| json!({
            "state": "idle",
            "detail": null,
            "updated_at_ms": 0,
        }))),
        None => Json(json!({ "state": "idle", "detail": null, "updated_at_ms": 0 })),
    }
}

pub async fn list_memory(
    State(state): State<SharedState>,
    identity: Identity,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let scope = request_scope(&query);
    let partition = identity.partition();
    // 项目级无 active workspace → 空列表（Q1：不兜底）；系统级与工作区无关。
    let result = match scope {
        MemoryScope::Project => match state.active_workspace().await {
            Some(ws) => state
                .memory
                .store_for(partition, StdPath::new(&ws))
                .and_then(|store| store.list().map_err(Into::into)),
            None => return Json(json!({ "memories": [], "scope": scope.as_str() })),
        },
        MemoryScope::System => state
            .memory
            .store_global(partition)
            .and_then(|store| store.list().map_err(Into::into)),
    };
    match result {
        Ok(headers) => {
            let items: Vec<Value> = headers
                .iter()
                .map(|h| {
                    json!({
                        "filename": h.filename,
                        "description": h.description,
                        "memory_type": h.memory_type.map(|t| t.as_str()),
                    })
                })
                .collect();
            Json(json!({ "memories": items, "scope": scope.as_str() }))
        }
        Err(e) => Json(json!({ "error": e.to_string() })),
    }
}

pub async fn save_memory(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    // scope 由 body 可选字段指定（缺省 project，向后兼容）。
    let scope = MemoryScope::parse(body.get("scope").and_then(|v| v.as_str()));
    let store = memory_store(&state, identity.partition(), scope)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let memory_type = body
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("project");
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let content = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let ty = ava_harness::memory::parse_memory_type(memory_type).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid memory type: {memory_type}"),
        )
    })?;
    let path = store
        .save(name, ty, description, content)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(
        json!({ "ok": true, "scope": scope.as_str(), "path": path.to_string_lossy() }),
    ))
}

/// 读取一条记忆（frontmatter 解析后的 name/description/type + 正文）。
pub async fn read_memory(
    State(state): State<SharedState>,
    identity: Identity,
    Path(file): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let store = memory_store(&state, identity.partition(), request_scope(&query))
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if file.eq_ignore_ascii_case(ava_harness::memory::ENTRYPOINT_NAME) {
        return Err((
            StatusCode::BAD_REQUEST,
            "MEMORY.md is the index file".into(),
        ));
    }
    match store
        .load(&file)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
    {
        Some(f) => Ok(Json(json!({
            "filename": f.filename,
            "name": f.name,
            "description": f.description,
            "memory_type": f.memory_type.map(|t| t.as_str()),
            "body": f.body,
        }))),
        None => Err((StatusCode::NOT_FOUND, format!("memory not found: {file}"))),
    }
}

/// 部分更新一条记忆（description/body 可选覆盖；类型在创建后固定、name
/// 不可改——改名等价删除后重建，避免 slug 变更残留旧文件）。
pub async fn update_memory(
    State(state): State<SharedState>,
    identity: Identity,
    Path(file): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let scope = request_scope(&query);
    let store = memory_store(&state, identity.partition(), scope)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let description = body.get("description").and_then(|v| v.as_str());
    let content = body.get("body").and_then(|v| v.as_str());
    let path = store
        .update(&file, None, description, content)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(
        json!({ "ok": true, "scope": scope.as_str(), "path": path.to_string_lossy() }),
    ))
}

pub async fn delete_memory(
    State(state): State<SharedState>,
    identity: Identity,
    Path(file): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let store = memory_store(&state, identity.partition(), request_scope(&query))
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    store
        .delete(&file)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(
        json!({ "ok": true, "scope": request_scope(&query).as_str() }),
    ))
}
