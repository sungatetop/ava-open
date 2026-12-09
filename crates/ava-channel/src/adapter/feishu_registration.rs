//! 飞书「一键创建智能体应用」注册原语（OAuth 2.0 Device Authorization Grant，RFC 8628）。
//!
//! 端点：`POST {accounts}/oauth/v1/app/registration`（form-urlencoded），三步握手：
//! ① `action=init` 校验环境支持 `client_secret`；② `action=begin` 取 `device_code` +
//! 二维码链接；③ `action=poll` 轮询授权结果（成功直回 `client_id`/`client_secret`，
//! 即自建应用的 app_id/app_secret，与 [`super::feishu::FeishuAdapter`] 完全兼容）。
//!
//! 本模块只提供**单次 HTTP 原语**与纯解析函数，轮询循环由上层（ava-server）驱动，
//! 保持低层可测试。注册参数以平台实际接受为准（`archetype=PersonalAgent` 等）。
//!
//! 注意：未确认/错误态以 **4xx + JSON body** 返回，因此不校验 HTTP 状态码，
//! 一律按 JSON 解析后再分类。

use std::time::Duration;

use serde_json::Value;

use super::ChannelError;

/// 国内飞书账号域名。
pub const FEISHU_ACCOUNTS_URL: &str = "https://accounts.feishu.cn";
/// 国际版 Lark 账号域名。
pub const LARK_ACCOUNTS_URL: &str = "https://accounts.larksuite.com";

/// 注册端点路径。
const REGISTRATION_PATH: &str = "/oauth/v1/app/registration";
/// 单次注册请求超时（注册端点使用独立短超时，避免扫码引导卡顿）。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 默认轮询间隔（begin 未返回 `interval` 时，RFC 8628 建议 5s）。
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// 默认链接有效期（begin 未返回 `expire_in` 时，官方默认 10 分钟、一次性）。
pub const DEFAULT_EXPIRE_IN: Duration = Duration::from_secs(600);

/// 账号域名：决定注册请求发往 `accounts.feishu.cn` 还是 `accounts.larksuite.com`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    /// 国内飞书（默认）。
    Feishu,
    /// 国际版 Lark。
    Lark,
}

impl Domain {
    /// 账号服务基地址。
    pub fn accounts_base_url(self) -> &'static str {
        match self {
            Self::Feishu => FEISHU_ACCOUNTS_URL,
            Self::Lark => LARK_ACCOUNTS_URL,
        }
    }
}

/// 租户品牌：poll 成功后由 `user_info.tenant_brand` 上报，用于识别国际版租户。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantBrand {
    /// 国内飞书租户。
    Feishu,
    /// 国际版 Lark 租户。
    Lark,
}

impl From<TenantBrand> for Domain {
    fn from(brand: TenantBrand) -> Self {
        match brand {
            TenantBrand::Feishu => Self::Feishu,
            TenantBrand::Lark => Self::Lark,
        }
    }
}

/// `begin` 返回：设备码 + 二维码链接 + 用户码 + 轮询节奏。
#[derive(Debug, Clone, PartialEq)]
pub struct RegisterBegin {
    /// 设备码（后续 poll 凭据）。
    pub device_code: String,
    /// 二维码/点击链接（`verification_uri_complete`），用户飞书 App 扫码后确认。
    pub qr_url: String,
    /// 展示给用户的确认码。
    pub user_code: String,
    /// 轮询间隔（收到 `slow_down` 时应 +5s）。
    pub interval: Duration,
    /// 链接有效期（默认 600s，一次性）。
    pub expire_in: Duration,
}

/// 单次 `poll` 结果分类。
#[derive(Debug, Clone, PartialEq)]
pub enum RegisterPoll {
    /// 用户尚未扫码/确认，继续按 interval 轮询。
    Pending,
    /// 轮询过快，interval 应 +5s。
    SlowDown,
    /// 用户在手机上拒绝授权。
    Denied,
    /// 链接过期或已使用。
    Expired,
    /// 授权成功，凭证直回（即自建应用 app_id / app_secret）。
    Success {
        app_id: String,
        app_secret: String,
        /// 应用主人的 open_id（`request_user_info=open_id` 时返回）。
        open_id: Option<String>,
        /// 租户品牌（缺省按国内飞书处理，与适配器默认域名一致）。
        tenant_brand: TenantBrand,
    },
}

/// 步骤 ①：环境初始化，校验平台支持 `client_secret` 认证方式。
pub async fn init(http: &reqwest::Client, domain: Domain) -> Result<(), ChannelError> {
    let res = post_registration(http, domain, &[("action", "init")]).await?;
    let supported = res
        .get("supported_auth_methods")
        .and_then(Value::as_array)
        .is_some_and(|methods| methods.iter().any(|v| v.as_str() == Some("client_secret")));
    if supported {
        Ok(())
    } else {
        Err(ChannelError::Platform(
            "当前环境不支持 client_secret 认证方式".into(),
        ))
    }
}

/// 步骤 ②：发起注册，返回二维码链接与设备码。
///
/// `reauth_app_id` 为已有应用的 app_id：传入时对**已有应用**走重新扫码确认
/// （增量授权，对应「重新授权」场景）。
/// 若平台忽略该参数则退化为新建应用，流程仍可完成。
pub async fn begin(
    http: &reqwest::Client,
    domain: Domain,
    reauth_app_id: Option<&str>,
) -> Result<RegisterBegin, ChannelError> {
    let mut form = vec![
        ("action", "begin"),
        ("archetype", "PersonalAgent"),
        ("auth_method", "client_secret"),
        ("request_user_info", "open_id"),
    ];
    if let Some(app_id) = reauth_app_id.filter(|s| !s.is_empty()) {
        form.push(("app_id", app_id));
    }
    let res = post_registration(http, domain, &form).await?;
    parse_begin(&res)
}

/// 步骤 ③（单次）：按 `device_code` 轮询授权结果。
pub async fn poll(
    http: &reqwest::Client,
    domain: Domain,
    device_code: &str,
) -> Result<RegisterPoll, ChannelError> {
    let res = post_registration(
        http,
        domain,
        &[("action", "poll"), ("device_code", device_code)],
    )
    .await?;
    Ok(classify_poll(&res))
}

async fn post_registration(
    http: &reqwest::Client,
    domain: Domain,
    form: &[(&str, &str)],
) -> Result<Value, ChannelError> {
    let url = format!("{}{REGISTRATION_PATH}", domain.accounts_base_url());
    let resp = http
        .post(url)
        .timeout(REQUEST_TIMEOUT)
        .form(form)
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?;
    // 未确认/错误态以 4xx + JSON body 返回，不校验状态码，一律按 JSON 解析。
    resp.json::<Value>()
        .await
        .map_err(|e| ChannelError::Platform(format!("注册响应解析失败: {e}")))
}

fn parse_begin(res: &Value) -> Result<RegisterBegin, ChannelError> {
    let required = |key: &str| -> Result<String, ChannelError> {
        res.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| ChannelError::Platform(format!("注册 begin 响应缺少 {key}")))
    };
    Ok(RegisterBegin {
        device_code: required("device_code")?,
        qr_url: required("verification_uri_complete")?,
        user_code: required("user_code")?,
        interval: seconds_field(res, "interval").unwrap_or(DEFAULT_POLL_INTERVAL),
        expire_in: seconds_field(res, "expire_in").unwrap_or(DEFAULT_EXPIRE_IN),
    })
}

fn seconds_field(res: &Value, key: &str) -> Option<Duration> {
    res.get(key)
        .and_then(Value::as_u64)
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
}

/// 纯分类：把 poll 响应 JSON 映射为 [`RegisterPoll`]。
///
/// 成功以 `client_id` + `client_secret` 同时存在为准；显式错误码按
/// `slow_down` / `access_denied` / `expired_token` 分类；其余（含无 error 字段、
/// 未知错误码）一律视为 pending，交由上层按 interval 继续轮询直至超时兜底。
fn classify_poll(res: &Value) -> RegisterPoll {
    let app_id = res.get("client_id").and_then(Value::as_str).unwrap_or("");
    let app_secret = res.get("client_secret").and_then(Value::as_str).unwrap_or("");
    if !app_id.is_empty() && !app_secret.is_empty() {
        let open_id = res
            .pointer("/user_info/open_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let tenant_brand = res
            .pointer("/user_info/tenant_brand")
            .and_then(Value::as_str)
            .and_then(|brand| match brand {
                "lark" => Some(TenantBrand::Lark),
                "feishu" => Some(TenantBrand::Feishu),
                _ => None,
            })
            .unwrap_or(TenantBrand::Feishu);
        return RegisterPoll::Success {
            app_id: app_id.to_string(),
            app_secret: app_secret.to_string(),
            open_id,
            tenant_brand,
        };
    }
    match res.get("error").and_then(Value::as_str) {
        Some("slow_down") => RegisterPoll::SlowDown,
        Some("access_denied") => RegisterPoll::Denied,
        Some("expired_token") => RegisterPoll::Expired,
        _ => RegisterPoll::Pending,
    }
}

#[cfg(test)]
#[path = "feishu_registration_tests.rs"]
mod tests;
