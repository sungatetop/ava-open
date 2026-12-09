//! 认证端点（M19 账号体系）。

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_server::auth::{AuthError, ProfilePatch};
use ava_server::utils::http::bearer_token;

use crate::SharedState;

/// AuthError → HTTP 响应（本地认证路径与企业路径共用）。
pub(crate) fn auth_err(e: AuthError) -> (StatusCode, String) {
    let code = match e {
        AuthError::UsernameTaken => StatusCode::CONFLICT,
        AuthError::InvalidCredentials => StatusCode::UNAUTHORIZED,
        AuthError::Disabled => StatusCode::FORBIDDEN,
        AuthError::InvalidUsername | AuthError::WeakPassword => StatusCode::BAD_REQUEST,
        AuthError::InvalidToken => StatusCode::UNAUTHORIZED,
        AuthError::Io(_) | AuthError::Json(_) | AuthError::Init(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    (code, e.to_string())
}

#[derive(serde::Deserialize)]
pub struct RegisterReq {
    username: String,
    password: String,
    nickname: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct LoginReq {
    username: String,
    password: String,
    remember: Option<bool>,
}

pub async fn auth_register(
    State(state): State<SharedState>,
    Json(req): Json<RegisterReq>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (token, user) = state
        .auth
        .register(&req.username, &req.password, req.nickname.as_deref())
        .map_err(auth_err)?;
    // 权威源回落：本地注册成功即切回 `local`（企业登录落盘 square 的反向动作）。
    if let Err(e) = state.app_settings.reset_authority_to_local() {
        tracing::warn!("本地注册后权威源回落失败: {e}");
    }
    // data_dir：环境锚点（P0-1 前端隔离）——前端以 (data_dir, user_id) 校验
    // localStorage 用户态是否属于当前数据目录，切目录后清库防泄漏。
    Ok(Json(json!({
        "token": token,
        "user": user,
        "data_dir": state.data_dir.display().to_string(),
    })))
}

pub async fn auth_login(
    State(state): State<SharedState>,
    Json(req): Json<LoginReq>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (token, user) = state
        .auth
        .login(&req.username, &req.password, req.remember.unwrap_or(false))
        .map_err(auth_err)?;
    // 权威源回落：本地登录成功即切回 `local`（企业登录落盘 square 的反向动作）。
    if let Err(e) = state.app_settings.reset_authority_to_local() {
        tracing::warn!("本地登录后权威源回落失败: {e}");
    }
    Ok(Json(json!({
        "token": token,
        "user": user,
        "data_dir": state.data_dir.display().to_string(),
    })))
}

pub async fn auth_logout(
    State(state): State<SharedState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    // 登出守卫（用户级数据隔离阶段四）：存在进行中的 run 时拒绝登出，
    // 防止分区切换打断写盘；前端据此提示先停止会话再登出。
    let (running, _busy) = state.sessions.running_sessions().await;
    if !running.is_empty() {
        return Err((
            StatusCode::CONFLICT,
            format!("仍有 {} 个会话在运行，请先停止会话后再登出", running.len()),
        ));
    }
    if let Some(token) = bearer_token(&headers) {
        state.auth.logout(&token);
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn auth_me(
    State(state): State<SharedState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let token = bearer_token(&headers)
        .ok_or(AuthError::InvalidToken)
        .map_err(auth_err)?;
    let user = state.auth.current_user(&token).map_err(auth_err)?;
    Ok(Json(json!({
        "user": user.public(),
        "data_dir": state.data_dir.display().to_string(),
    })))
}

pub async fn auth_update_profile(
    State(state): State<SharedState>,
    headers: axum::http::HeaderMap,
    Json(patch): Json<ProfilePatch>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let token = bearer_token(&headers)
        .ok_or(AuthError::InvalidToken)
        .map_err(auth_err)?;
    let user = state
        .auth
        .update_profile(&token, &patch)
        .map_err(auth_err)?;
    Ok(Json(json!({ "user": user })))
}

#[derive(serde::Deserialize)]
pub struct ChangePasswordReq {
    old_password: String,
    new_password: String,
}

pub async fn auth_change_password(
    State(state): State<SharedState>,
    headers: axum::http::HeaderMap,
    Json(req): Json<ChangePasswordReq>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let token = bearer_token(&headers)
        .ok_or(AuthError::InvalidToken)
        .map_err(auth_err)?;
    state
        .auth
        .change_password(&token, &req.old_password, &req.new_password)
        .map_err(auth_err)?;
    Ok(Json(json!({ "ok": true })))
}
