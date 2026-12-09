//! 企业认证网关客户端（ava_square 唯一账号权威源，方案 5.1 / 5.6）。
//!
//! 企业模式下 ava-server 只做三件事：转发（注册/登录/改密）、缓存身份投影
//! （影子用户，见 [`crate::auth`]）、签发本地会话。square 全部端点返回
//! HTTP 200 + `{status: "success"|"pending"|"error", message, ...}`，本模块
//! 统一解析 `status` 字段，并把业务错误经 [`map_square_error`] 翻译为真实
//! HTTP 状态码（方案 5.6.5 映射表）。

use std::time::Duration;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

/// ava_square 用户投影（square 侧 User JSON 契约：`password` 不外发）。
#[derive(Debug, Clone, Deserialize)]
pub struct SquareUser {
    pub id: String,
    pub name: String,
    pub email: String,
    /// `"user" | "admin"`。
    #[serde(default)]
    pub role: String,
    /// `"active" | "pending" | "disabled"`。
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub dept: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub created_at: Option<i64>,
}

/// square 注册/登录响应（共用；pending 仅出现在注册分支）。
#[derive(Debug, Deserialize)]
pub struct SquareAuthResponse {
    /// `"success" | "pending" | "error"`。
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    /// 成功时 square 签发的 JWT（企业改密转发要用）。
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub user: Option<SquareUser>,
}

/// square server-info 响应（匿名探测，方案 4.3）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SquareServerInfo {
    #[serde(default)]
    pub server_name: Option<String>,
    #[serde(default)]
    pub registration: Option<SquareRegistration>,
}

/// square 注册准入策略。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SquareRegistration {
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub auto_approve: bool,
}

/// square 注册请求体（字段映射见方案 5.6.2；`role`/`status` 由 square 判定，
/// 客户端不可传）。
#[derive(Debug, Serialize)]
pub struct SquareRegisterRequest {
    pub name: String,
    pub email: String,
    pub phone: String,
    pub password: String,
    pub dept: Option<String>,
    pub position: Option<String>,
}

/// square 登录请求体：`account` 可填手机号或邮箱，服务端按 `email = ? OR
/// phone = ?` 双查（决策 D9），不做「含 @ 路由」推断。
#[derive(Debug, Serialize)]
struct SquareLoginRequest<'a> {
    account: &'a str,
    password: &'a str,
}

/// square 改密请求体。
#[derive(Debug, Serialize)]
struct SquareChangePasswordRequest<'a> {
    old_password: &'a str,
    new_password: &'a str,
}

/// square 实例绑定请求体（P4 通知中心；user_id 由 square 从 JWT 取，禁止请求体指定）。
#[derive(Debug, Serialize)]
struct SquareInstanceBindRequest<'a> {
    instance_id: &'a str,
    registry_url: &'a str,
}

/// 企业认证转发结果。
#[derive(Debug)]
pub enum SquareAuthOutcome {
    /// 注册待管理员审批：不建影子用户、不签发会话，上层返回 202。
    Pending,
    /// 成功：square 用户 + square JWT（user 装箱压平枚举尺寸）。
    Success {
        token: String,
        user: Box<SquareUser>,
    },
}

/// 企业认证客户端错误。
#[derive(Debug, thiserror::Error)]
pub enum EnterpriseError {
    /// 广场不可达（网络错误 / 超时 / 非 2xx / 非 square 响应）→ 502。
    #[error("无法连接企业广场")]
    Unreachable,
    /// square 业务错误（HTTP 200 + `status:"error"`）→ 经 [`map_square_error`] 翻译。
    #[error("{0}")]
    Square(String),
}

/// square 业务错误 → 真实 HTTP 状态码与文案（方案 5.6.5 映射表，集中维护便于单测）。
///
/// 账号枚举防护：`账号或密码错误`（标识不存在或口令错误）映射到同一状态码与
/// 同一句文案，ava-server 侧不得对两种标识返回不同提示。
pub fn map_square_error(message: &str) -> (StatusCode, String) {
    match message {
        "该邮箱已被注册" => (StatusCode::CONFLICT, "该邮箱已注册，请直接登录".into()),
        "该手机号已被注册" => (StatusCode::CONFLICT, "该手机号已注册，请直接登录".into()),
        "邮箱格式不正确"
        | "手机号格式不正确"
        | "手机号不能为空"
        | "密码长度至少 8 位"
        | "新密码长度至少 8 位"
        | "新密码不能与原密码相同"
        | "用户名不能为空"
        | "请输入邮箱或手机号" => (StatusCode::BAD_REQUEST, message.into()),
        "账号或密码错误" => (StatusCode::UNAUTHORIZED, "邮箱或手机号或密码错误".into()),
        "原密码不正确" => (StatusCode::UNAUTHORIZED, message.into()),
        "账号待管理员审批" | "账号已被禁用" | "该企业未开放注册，请联系管理员" => {
            (StatusCode::FORBIDDEN, message.into())
        }
        "用户不存在" | "未登录或登录已过期" => {
            (StatusCode::UNAUTHORIZED, "会话已失效，请重新登录".into())
        }
        "需要管理员权限" => (StatusCode::FORBIDDEN, "无权限".into()),
        // 未识别的 square 错误：原样回传 502，保留现场便于排查。
        other => (StatusCode::BAD_GATEWAY, other.to_string()),
    }
}

/// 归一化企业广场地址（方案 5.6.4 步骤 1）：trim → 去尾斜杠 → 无 scheme 时补
/// `https://` → 仅允许 http/https → 拒绝用户信息（`@`）与路径穿越 → 保留显式
/// 路径前缀（反代部署场景）。
pub fn normalize_registry_url(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("企业地址不能为空".into());
    }
    if trimmed.split(['/', '?', '#']).any(|seg| seg == "..") {
        return Err("企业地址不能包含路径穿越".into());
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    if with_scheme.contains('@') {
        return Err("企业地址不能包含用户信息".into());
    }
    let url = url::Url::parse(&with_scheme).map_err(|_| "企业地址格式不正确".to_string())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("企业地址仅支持 http/https".into());
    }
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or("企业地址缺少主机名")?;
    let mut out = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        out.push(':');
        out.push_str(&port.to_string());
    }
    let path = url.path().trim_end_matches('/');
    out.push_str(path);
    Ok(out)
}

/// 解析企业登录标识：`account`（手机号或邮箱）优先，兼容旧 `email` 字段；
/// 两者都空（或纯空白）→ Err（400「请输入邮箱或手机号」，与 square 同文案）。
pub fn resolve_login_account(account: Option<&str>, email: Option<&str>) -> Result<String, String> {
    fn pick(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|s| !s.is_empty())
    }
    pick(account)
        .or_else(|| pick(email))
        .map(str::to_string)
        .ok_or_else(|| "请输入邮箱或手机号".to_string())
}

/// 企业注册本地前置校验（方案 5.6.4 步骤 2 / 实现坑位 #4：square 注册端点
/// 自身校验不全，代理层先拦；文案与 square 保持一致）。
pub fn validate_enterprise_register(
    email: &str,
    phone: &str,
    password: &str,
    name: &str,
) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("用户名不能为空".into());
    }
    if !is_valid_email(email.trim()) {
        return Err("邮箱格式不正确".into());
    }
    if phone.trim().is_empty() {
        return Err("手机号不能为空".into());
    }
    if !is_valid_phone(phone.trim()) {
        return Err("手机号格式不正确".into());
    }
    if password.chars().count() < 8 {
        return Err("密码长度至少 8 位".into());
    }
    Ok(())
}

/// email 宽松校验（与 square 同口径）：非空、含单个 `@`、local 与 domain 均非空。
fn is_valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !email.chars().any(char::is_whitespace)
}

/// 中国大陆手机号规则（方案 9.10：本期硬编码，后续可配置化）。
fn is_valid_phone(phone: &str) -> bool {
    let bytes = phone.as_bytes();
    bytes.len() == 11
        && bytes[0] == b'1'
        && (b'3'..=b'9').contains(&bytes[1])
        && bytes[2..].iter().all(u8::is_ascii_digit)
}

/// 企业认证 HTTP 客户端（10 秒总超时，覆盖连接与响应，避免 UI 长时间挂起）。
pub struct EnterpriseClient {
    http: reqwest::Client,
}

impl EnterpriseClient {
    /// 构建客户端；reqwest 初始化失败（罕见）由调用方转为 500。
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()?,
        })
    }

    /// GET `{base}/square/v1/auth/server-info`（匿名探测可达性与注册准入）。
    pub async fn server_info(&self, base: &str) -> Result<SquareServerInfo, EnterpriseError> {
        let resp = self
            .http
            .get(format!("{base}/square/v1/auth/server-info"))
            .send()
            .await
            .map_err(|_| EnterpriseError::Unreachable)?;
        parse_json(resp).await
    }

    /// POST `{base}/square/v1/auth/register`（body 只含 name/email/phone/password/dept/position）。
    pub async fn register(
        &self,
        base: &str,
        payload: &SquareRegisterRequest,
    ) -> Result<SquareAuthOutcome, EnterpriseError> {
        let resp = self
            .http
            .post(format!("{base}/square/v1/auth/register"))
            .json(payload)
            .send()
            .await
            .map_err(|_| EnterpriseError::Unreachable)?;
        let body: SquareAuthResponse = parse_json(resp).await?;
        parse_auth_response(body)
    }

    /// POST `{base}/square/v1/auth/login`（`account` = 手机号或邮箱，square 双查命中）。
    pub async fn login(
        &self,
        base: &str,
        account: &str,
        password: &str,
    ) -> Result<SquareAuthOutcome, EnterpriseError> {
        let resp = self
            .http
            .post(format!("{base}/square/v1/auth/login"))
            .json(&SquareLoginRequest { account, password })
            .send()
            .await
            .map_err(|_| EnterpriseError::Unreachable)?;
        let body: SquareAuthResponse = parse_json(resp).await?;
        parse_auth_response(body)
    }

    /// POST `{base}/square/v1/auth/password`（Bearer square JWT 改密代理）。
    pub async fn change_password(
        &self,
        base: &str,
        square_token: &str,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), EnterpriseError> {
        let resp = self
            .http
            .post(format!("{base}/square/v1/auth/password"))
            .bearer_auth(square_token)
            .json(&SquareChangePasswordRequest {
                old_password,
                new_password,
            })
            .send()
            .await
            .map_err(|_| EnterpriseError::Unreachable)?;
        let body: SquareAuthResponse = parse_json(resp).await?;
        match body.status.as_str() {
            "success" => Ok(()),
            "error" => Err(EnterpriseError::Square(body.message.unwrap_or_default())),
            other => Err(EnterpriseError::Square(format!(
                "企业广场返回未知状态: {other}"
            ))),
        }
    }

    /// 底层 HTTP 客户端访问器（通知中心等透传代理复用同一连接池与超时配置）。
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// POST `{base}/square/v1/gateway/my/instance-bind`（Bearer square JWT；
    /// upsert 实例 → 用户绑定，square 据此把 `notify.user.{uid}` 定向推送到本实例）。
    pub async fn instance_bind(
        &self,
        base: &str,
        square_token: &str,
        instance_id: &str,
        registry_url: &str,
    ) -> Result<(), EnterpriseError> {
        let resp = self
            .http
            .post(format!("{base}/square/v1/gateway/my/instance-bind"))
            .bearer_auth(square_token)
            .json(&SquareInstanceBindRequest {
                instance_id,
                registry_url,
            })
            .send()
            .await
            .map_err(|_| EnterpriseError::Unreachable)?;
        let body: SquareAuthResponse = parse_json(resp).await?;
        match body.status.as_str() {
            "success" => Ok(()),
            "error" => Err(EnterpriseError::Square(body.message.unwrap_or_default())),
            other => Err(EnterpriseError::Square(format!(
                "企业广场返回未知状态: {other}"
            ))),
        }
    }
}

/// 校验 square 响应可达性并解析 JSON（非 2xx / 非 square JSON 一律视为不可达）。
async fn parse_json<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
) -> Result<T, EnterpriseError> {
    let resp = resp
        .error_for_status()
        .map_err(|_| EnterpriseError::Unreachable)?;
    resp.json::<T>()
        .await
        .map_err(|_| EnterpriseError::Unreachable)
}

/// 解析 square 认证响应的 `status` 分支（register/login 共用）。
fn parse_auth_response(body: SquareAuthResponse) -> Result<SquareAuthOutcome, EnterpriseError> {
    match body.status.as_str() {
        // 注册待审批：square 未签发 token，上层不建影子用户、不签发本地会话。
        "pending" => Ok(SquareAuthOutcome::Pending),
        "success" => {
            let token = body
                .token
                .ok_or_else(|| EnterpriseError::Square("企业广场未返回会话令牌".into()))?;
            let user = body
                .user
                .ok_or_else(|| EnterpriseError::Square("企业广场未返回用户信息".into()))?;
            Ok(SquareAuthOutcome::Success {
                token,
                user: Box::new(user),
            })
        }
        "error" => Err(EnterpriseError::Square(
            body.message
                .unwrap_or_else(|| "企业广场返回未知错误".into()),
        )),
        other => Err(EnterpriseError::Square(format!(
            "企业广场返回未知状态: {other}"
        ))),
    }
}

#[cfg(test)]
#[path = "enterprise_auth_tests.rs"]
mod tests;
