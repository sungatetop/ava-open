//! Skills 管理端点。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::SharedState;

pub async fn list_skills(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({ "skills": state.skills.list() }))
}

pub async fn get_skill(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .skills
        .get(&name)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown skill: {name}")))
        .map(Json)
}

pub async fn create_skill(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let instructions = body
        .get("instructions")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("project");
    let result = state
        .skills
        .create(name, description, instructions, scope)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(result))
}

pub async fn update_skill(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let description = body.get("description").and_then(|v| v.as_str());
    let instructions = body.get("instructions").and_then(|v| v.as_str());
    let result = state
        .skills
        .update(&name, description, instructions)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(result))
}

pub async fn delete_skill(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let result = state
        .skills
        .delete(&name)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(result))
}

pub async fn set_skill_enabled(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let enabled = body
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let result = state
        .skills
        .set_enabled(&name, enabled)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(result))
}

pub async fn list_square_skills(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({ "skills": state.skills.list_square() }))
}

pub async fn install_square_skill(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("project");
    let result = state
        .skills
        .install_square(&name, scope)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(result))
}

#[derive(serde::Deserialize)]
pub struct ImportQuery {
    pub scope: Option<String>,
}

/// 从上传的技能包导入技能（agentskills 规范打包：`.zip` / `.skill`，raw zip 字节流）。
/// `?scope=global|project`（缺省 project）。
pub async fn import_skill(
    State(state): State<SharedState>,
    Query(query): Query<ImportQuery>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .skills
        .import_archive(&body, query.scope.as_deref().unwrap_or("project"))
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
        .map(Json)
}

#[derive(serde::Deserialize)]
pub struct SkillSearchBody {
    pub query: String,
    pub limit: Option<usize>,
}

/// 技能检索（POST /v1/skills/search）：`{query, limit?}` → TF-IDF 打分结果
/// （name/description/score，缺省 limit 5）。走 skill search 开关门控
/// （默认开，可关 → 403），供前端 / 冒烟 / M3 skill-gap 推荐来源对接。
pub async fn search_skills(
    State(state): State<SharedState>,
    Json(body): Json<SkillSearchBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !ava_server::skill_search::search_enabled(&state.app_settings) {
        return Err((
            StatusCode::FORBIDDEN,
            "skill search is disabled".to_string(),
        ));
    }
    let limit = body
        .limit
        .unwrap_or(ava_harness::skills::DEFAULT_SEARCH_LIMIT)
        .clamp(1, 50);
    let index = {
        let loader = state.skills.loader();
        let loader = loader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loader.search_index()
    };
    let results = ava_harness::skills::search_skills(&body.query, &index, limit);
    Ok(Json(json!({
        "results": results
            .iter()
            .map(|r| json!({ "name": r.name, "description": r.description, "score": r.score }))
            .collect::<Vec<_>>()
    })))
}
