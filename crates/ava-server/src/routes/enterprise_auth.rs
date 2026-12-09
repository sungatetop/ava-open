//! 企业认证网关端点（ava_square 唯一账号权威源，方案 5.3 / 5.6）。
//!
//! 响应体与本地 `/v1/auth/*` 完全同构（`{token, user}`），前端登录页无需区分
//! 两种权威源。成功动作统一写配置：`square.registry_url` + `square.enabled` +
//! `auth.authority = "square"`（[`ava_server::app_settings::AppSettings::connect_enterprise`]
//! 是 `registry_url` 的唯一写入点，设置接口拒收该键）。

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_server::auth::UserPublic;
use ava_server::enterprise_auth::{
    self, EnterpriseError, SquareAuthOutcome, SquareRegisterRequest, SquareUser,
};
use ava_server::utils::http::bearer_token;

use crate::routes::auth::auth_err;
use crate::SharedState;

/// square JWT 在密钥存储中的键前缀（`square:user_token:<square_user_id>`）。
pub(crate) const SQUARE_TOKEN_KEY_PREFIX: &str = "square:user_token:";

/// 企业客户端错误 → HTTP 响应（业务错误经 [`enterprise_auth::map_square_error`]
/// 集中翻译，网络错误固定 502「无法连接企业广场」）。
fn enterprise_err(e: EnterpriseError) -> (StatusCode, String) {
    match e {
        EnterpriseError::Unreachable => (StatusCode::BAD_GATEWAY, e.to_string()),
        EnterpriseError::Square(message) => enterprise_auth::map_square_error(&message),
    }
}

/// 解析企业地址：请求携带优先（首次连接场景），企业模式下缺省回退已保存配置；
/// 非企业模式不回退——避免把开发默认的本地广场地址误当企业权威。
fn resolve_registry_url(
    state: &SharedState,
    explicit: Option<&str>,
) -> Result<String, (StatusCode, String)> {
    let explicit = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let raw = match explicit {
        Some(url) => url,
        None if state.app_settings.auth_authority() == "square" => {
            state.app_settings.saved_square_registry_url().ok_or((
                StatusCode::BAD_REQUEST,
                "企业广场地址未配置，请先填写企业地址".to_string(),
            ))?
        }
        None => return Err((StatusCode::BAD_REQUEST, "请先填写企业广场地址".to_string())),
    };
    enterprise_auth::normalize_registry_url(&raw).map_err(|e| (StatusCode::BAD_REQUEST, e))
}

/// 企业认证成功收尾：签发本地会话（影子用户 + 7 天 TTL）→ 保存 square JWT 到
/// 密钥库（键 `square:user_token:<square_user_id>`）→ 写入 square.registry_url /
/// enabled / auth.authority 并落盘 → 平台内置模型注入（A3：拉取清单 reconcile
/// 进 models 表 + 会话令牌写 `provider:square` 组键）。落盘/注入失败均不阻断
/// 登录（会话已有效），仅告警并在响应带 `model_sync: "failed"` 供前端提示。
///
/// 返回 `(本地会话令牌, 用户, model_sync)`；`model_sync` 为 `"ok"` / `"failed"`。
async fn finish_enterprise_auth(
    state: &SharedState,
    base: &str,
    square_token: &str,
    square_user: &SquareUser,
) -> Result<(String, UserPublic, &'static str), (StatusCode, String)> {
    let (token, user) = state
        .auth
        .issue_enterprise_session(base, square_user)
        .map_err(auth_err)?;
    let token_key = format!("{SQUARE_TOKEN_KEY_PREFIX}{}", square_user.id);
    // 分区按刚签发的本地用户解析（座位槽此时尚未绑定该用户）。
    let partition = ava_harness::transcript::UserPartition::for_user(&state.data_dir, &user.id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 块作用域收口：std MutexGuard !Send，绝不能跨 await 持有（下方 sync await）。
    {
        let mut store = state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(e) = store.set_in(&partition, &token_key, square_token) {
            tracing::warn!("square JWT 保存失败（企业改密将不可用）: {e}");
        }
    }
    if let Err(e) = state.app_settings.connect_enterprise(base) {
        tracing::warn!("企业连接配置落盘失败: {e}");
    }
    // 内置模型注入（D9/D10/D11/D12）：清单 reconcile + 会话令牌写代理组键。
    // 失败不阻断登录；前端按 model_sync 提示「内置模型暂不可用」。
    let model_sync = match ava_server::square_models::sync_builtin_models(
        &partition,
        &state.models,
        &state.secrets,
        &state.router,
        base,
        square_token,
        &token,
        state.server_port,
    )
    .await
    {
        Ok(outcome) => {
            tracing::info!(
                upserted = outcome.upserted,
                soft_deleted = outcome.soft_deleted,
                "内置模型清单注入完成"
            );
            "ok"
        }
        Err(e) => {
            tracing::warn!("内置模型清单注入失败（不阻断登录）: {e}");
            "failed"
        }
    };
    // 实例绑定（P4 通知中心）：square 据此把 notify.user.{square_user_id} 的 WS
    // 推送落到本实例。fire-and-forget：失败仅告警，不阻断登录、不拖慢响应。
    let bind_state = state.clone();
    let bind_base = base.to_string();
    let bind_token = square_token.to_string();
    let bind_user_id = square_user.id.clone();
    tokio::spawn(async move {
        let instance_id = ava_server::instance_id::load_or_create_instance_id(&bind_state.data_dir);
        if let Err(e) = bind_state
            .enterprise
            .instance_bind(&bind_base, &bind_token, &instance_id, &bind_base)
            .await
        {
            tracing::warn!(
                user_id = %bind_user_id,
                error = %e,
                "square instance-bind 失败，通知推送可能不可达"
            );
        }
    });
    Ok((token, user, model_sync))
}

// ---- GET /v1/auth/authority ----

/// 当前认证权威源与已保存的企业广场地址（前端登录页据此分流本地/企业表单）。
pub async fn auth_authority(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({
        "authority": state.app_settings.auth_authority(),
        "registry_url": state.app_settings.saved_square_registry_url(),
    }))
}

// ---- GET /v1/auth/enterprise/server-info ----

#[derive(Debug, Deserialize)]
pub struct ServerInfoQuery {
    registry_url: Option<String>,
}

/// 代理探测企业广场（匿名）：返回 server_name 与注册准入策略，前端底部面板
/// 用它做连接校验与「是否开放注册」提示。
pub async fn enterprise_server_info(
    State(state): State<SharedState>,
    Query(query): Query<ServerInfoQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let base = resolve_registry_url(&state, query.registry_url.as_deref())?;
    let info = state
        .enterprise
        .server_info(&base)
        .await
        .map_err(enterprise_err)?;
    Ok(Json(json!({
        "server_name": info.server_name,
        "registration": info.registration,
        "registry_url": base,
    })))
}

// ---- POST /v1/auth/enterprise/register ----

#[derive(Debug, Deserialize)]
pub struct EnterpriseRegisterReq {
    registry_url: Option<String>,
    email: String,
    phone: String,
    password: String,
    name: String,
    dept: Option<String>,
    position: Option<String>,
}

/// 企业注册代理：本地前置校验 → 探测注册准入 → 转发 square → pending 返回
/// 202（不建影子用户不签发会话）→ success 签发本地会话并写企业配置。
pub async fn enterprise_register(
    State(state): State<SharedState>,
    Json(req): Json<EnterpriseRegisterReq>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let base = resolve_registry_url(&state, req.registry_url.as_deref())?;
    enterprise_auth::validate_enterprise_register(&req.email, &req.phone, &req.password, &req.name)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let info = state
        .enterprise
        .server_info(&base)
        .await
        .map_err(enterprise_err)?;
    let open = info.registration.as_ref().map(|r| r.open).unwrap_or(true);
    if !open {
        return Err((
            StatusCode::FORBIDDEN,
            "该企业未开放注册，请联系管理员".to_string(),
        ));
    }
    let payload = SquareRegisterRequest {
        name: req.name.trim().to_string(),
        email: req.email.trim().to_string(),
        phone: req.phone.trim().to_string(),
        password: req.password.clone(),
        dept: req.dept.clone(),
        position: req.position.clone(),
    };
    match state
        .enterprise
        .register(&base, &payload)
        .await
        .map_err(enterprise_err)?
    {
        SquareAuthOutcome::Pending => Ok((
            StatusCode::ACCEPTED,
            Json(json!({ "status": "pending", "message": "注册申请已提交，等待管理员审批" })),
        )),
        SquareAuthOutcome::Success { token, user } => {
            let (token, user, model_sync) =
                finish_enterprise_auth(&state, &base, &token, &user).await?;
            Ok((
                StatusCode::OK,
                Json(json!({
                    "token": token,
                    "user": user,
                    "data_dir": state.data_dir.display().to_string(),
                    "model_sync": model_sync,
                })),
            ))
        }
    }
}

// ---- POST /v1/auth/enterprise/login ----

#[derive(Debug, Deserialize)]
pub struct EnterpriseLoginReq {
    registry_url: Option<String>,
    /// 手机号或邮箱（与 square 的 `account` 字段对齐，双查命中）。
    account: Option<String>,
    /// 旧字段，向后兼容；与 `account` 同时提供时以 `account` 为准。
    email: Option<String>,
    password: String,
    /// 本地登录语义；企业会话 TTL 固定 7 天（决策 D4），此字段仅接受不使用。
    #[allow(dead_code)]
    remember: Option<bool>,
}

/// 企业登录代理：解析 account/email → 转发 square → pending 兜底 403 →
/// success 兜底校验状态（square 已拦截，代理层二次防护）→ 签发本地会话。
pub async fn enterprise_login(
    State(state): State<SharedState>,
    Json(req): Json<EnterpriseLoginReq>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let base = resolve_registry_url(&state, req.registry_url.as_deref())?;
    let account =
        enterprise_auth::resolve_login_account(req.account.as_deref(), req.email.as_deref())
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    match state
        .enterprise
        .login(&base, &account, &req.password)
        .await
        .map_err(enterprise_err)?
    {
        SquareAuthOutcome::Pending => Err((StatusCode::FORBIDDEN, "账号待管理员审批".to_string())),
        SquareAuthOutcome::Success { token, user } => {
            if user.status == "pending" {
                return Err((StatusCode::FORBIDDEN, "账号待管理员审批".to_string()));
            }
            if user.status == "disabled" {
                return Err((StatusCode::FORBIDDEN, "账号已被禁用".to_string()));
            }
            let (token, user, model_sync) =
                finish_enterprise_auth(&state, &base, &token, &user).await?;
            Ok(Json(json!({
                "token": token,
                "user": user,
                "data_dir": state.data_dir.display().to_string(),
                "model_sync": model_sync,
            })))
        }
    }
}

// ---- POST /v1/auth/enterprise/password ----

#[derive(Debug, Deserialize)]
pub struct EnterprisePasswordReq {
    old_password: String,
    new_password: String,
}

/// 企业改密代理：本地会话 → 影子用户 → 密钥库中的 square JWT → 转发 square。
/// 响应体与本地改密同构（`{ok: true}`）。
pub async fn enterprise_password(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(req): Json<EnterprisePasswordReq>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let token = bearer_token(&headers).ok_or_else(|| {
        (
            StatusCode::UNAUTHORIZED,
            "会话已失效，请重新登录".to_string(),
        )
    })?;
    let user = state.auth.current_user(&token).map_err(auth_err)?;
    if user.external_source.as_deref() != Some("square") {
        return Err((
            StatusCode::BAD_REQUEST,
            "当前账号不是企业账号，请使用本地改密入口".to_string(),
        ));
    }
    if req.new_password.chars().count() < 8 {
        return Err((StatusCode::BAD_REQUEST, "新密码长度至少 8 位".to_string()));
    }
    let base = user
        .external_registry
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                "会话已失效，请重新登录".to_string(),
            )
        })?;
    let id = &user.id;
    let token_key = format!("{SQUARE_TOKEN_KEY_PREFIX}{id}");
    let partition = ava_harness::transcript::UserPartition::for_user(&state.data_dir, id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 块作用域收口：std MutexGuard !Send，绝不能跨 await 持有。
    let square_token = {
        let store = state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.get_in(&partition, &token_key).ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                "企业凭据缺失，请重新登录企业账号".to_string(),
            )
        })?
    };
    state
        .enterprise
        .change_password(&base, &square_token, &req.old_password, &req.new_password)
        .await
        .map_err(enterprise_err)?;
    Ok(Json(json!({ "ok": true })))
}
