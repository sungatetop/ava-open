//! 钉钉「扫码创建应用」注册原语（device-code app-registration 流）。
//!
//! 端点：`POST {oapi}/app/registration/{init,begin,poll}`（JSON body），
//! 手机钉钉扫码 `verification_uri_complete`
//! 后在其租户内自动创建内部应用 + 机器人，poll 成功直回 `client_id` /
//! `client_secret`（即应用凭证，与 [`super::dingtalk::DingTalkAdapter`] 完全兼容）。
//!
//! 本模块只提供**单次 HTTP 原语**与纯解析函数，轮询循环由上层（ava-server）驱动，
//! 保持低层可测试。与飞书注册原语（[`super::feishu_registration`]）的关键差异：
//!
//! - JSON body + 三个独立路径（飞书为 form + 单端点 + `action` 字段）；
//! - HTTP 状态码可信（非 2xx 直接报错），业务错误以 `errcode != 0` 表达
//!   （飞书错误态为 4xx + JSON body，状态码不可信）；
//! - 无 `slow_down` 退避、无 `user_code` 展示码、无增量授权（reauth）、无国际版；
//! - poll 成功不回传用户标识，上层无法据此自动填充白名单。
//!
//! 注意：该协议目前未在开放平台公开文档化，属钉钉扫码链路依赖的事实契约，
//! 上层必须保留「手填 Client ID/Secret」兜底路径。

use std::time::Duration;

use serde_json::{Value, json};

use super::ChannelError;

/// 钉钉开放接口基地址（注册三端点挂在 oapi 域下）。
pub const DINGTALK_OAPI_URL: &str = "https://oapi.dingtalk.com";
/// 注册来源标识：随 init 请求上报，并附加到二维码 URL 的 `source` 查询参数，
/// 便于平台侧归因。
///
/// 注意：扫码页会校验该来源并拒绝未知值——自定义 `AVA` 实测被拒
/// （「当前二维码的创建来源无效」），故沿用现默认值先保通链路；
/// 后续如需自有来源标识，须在钉钉侧注册后再切换。
pub const SOURCE: &str = "DING_DSH";

/// 注册端点路径。
const INIT_PATH: &str = "/app/registration/init";
const BEGIN_PATH: &str = "/app/registration/begin";
const POLL_PATH: &str = "/app/registration/poll";
/// 单次注册请求超时（与飞书注册原语一致，避免扫码引导卡顿）。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 默认轮询间隔（begin 未返回 `interval` 时缺省 5s）。
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// 默认链接有效期（begin 未返回 `expires_in` 时，官方缺省 2 小时；
/// 上层会话会另行收敛展示时长，见落地方案差异清单 #5）。
pub const DEFAULT_EXPIRE_IN: Duration = Duration::from_secs(7200);

/// `begin` 返回：设备码 + 二维码链接 + 轮询节奏。
#[derive(Debug, Clone, PartialEq)]
pub struct RegisterBegin {
    /// 设备码（后续 poll 凭据）。
    pub device_code: String,
    /// 二维码链接（`verification_uri_complete`，已附加 `source` 参数），
    /// 用户手机钉钉扫码后确认组织与机器人信息完成创建。
    pub qr_url: String,
    /// 轮询间隔。
    pub interval: Duration,
    /// 链接有效期。
    pub expire_in: Duration,
}

/// 单次 `poll` 结果分类。
#[derive(Debug, Clone, PartialEq)]
pub enum RegisterPoll {
    /// 用户尚未扫码/确认，继续按 interval 轮询（未知 status 同样归入此处，
    /// 由上层以会话超时兜底）。
    Waiting,
    /// 授权失败（含 SUCCESS 但凭证缺失的异常态），携带失败原因。
    Fail(String),
    /// 二维码链接过期。
    Expired,
    /// 授权成功，凭证直回（即应用的 Client ID / Client Secret）。
    Success {
        client_id: String,
        client_secret: String,
    },
}

/// 发起注册：`init` 取 `nonce` → `begin` 换二维码与设备码（合并为一次调用，
/// 上层少一次握手）。
pub async fn begin(http: &reqwest::Client) -> Result<RegisterBegin, ChannelError> {
    let init = post_json(http, INIT_PATH, &json!({ "source": SOURCE }), "init").await?;
    let nonce = required_str(&init, "nonce", "init")?;
    let res = post_json(http, BEGIN_PATH, &json!({ "nonce": nonce }), "begin").await?;
    parse_begin(&res)
}

/// 步骤 ③（单次）：按 `device_code` 轮询授权结果。
pub async fn poll(
    http: &reqwest::Client,
    device_code: &str,
) -> Result<RegisterPoll, ChannelError> {
    let res = post_json(
        http,
        POLL_PATH,
        &json!({ "device_code": device_code }),
        "poll",
    )
    .await?;
    Ok(classify_poll(&res))
}

/// 单次注册请求：HTTP 非 2xx 直接报错（钉钉状态码可信，与飞书不同）；
/// 2xx 后按 `errcode != 0` 报错（`errcode` 缺失按成功处理，保持宽容）。
async fn post_json(
    http: &reqwest::Client,
    path: &str,
    body: &Value,
    action: &str,
) -> Result<Value, ChannelError> {
    let url = format!("{DINGTALK_OAPI_URL}{path}");
    let resp = http
        .post(url)
        .timeout(REQUEST_TIMEOUT)
        .json(body)
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?;
    let status = resp.status();
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| ChannelError::Platform(format!("[{action}] 响应解析失败: {e}")))?;
    if !status.is_success() {
        return Err(ChannelError::Platform(format!(
            "[{action}] HTTP {status}: {}",
            brief(&payload)
        )));
    }
    if payload
        .get("errcode")
        .and_then(Value::as_i64)
        .is_some_and(|code| code != 0)
    {
        let errmsg = payload
            .get("errmsg")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(ChannelError::Platform(format!(
            "[{action}] {errmsg} (errcode={})",
            payload.get("errcode").and_then(Value::as_i64).unwrap_or(-1)
        )));
    }
    Ok(payload)
}

/// 提取非空字符串字段（init/begin 必填项校验）。
fn required_str(res: &Value, key: &str, action: &str) -> Result<String, ChannelError> {
    res.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ChannelError::Platform(format!("[{action}] 响应缺少 {key}")))
}

fn parse_begin(res: &Value) -> Result<RegisterBegin, ChannelError> {
    let device_code = required_str(res, "device_code", "begin")?;
    let qr_url = with_source_param(&required_str(res, "verification_uri_complete", "begin")?);
    Ok(RegisterBegin {
        device_code,
        qr_url,
        interval: seconds_field(res, "interval").unwrap_or(DEFAULT_POLL_INTERVAL),
        expire_in: seconds_field(res, "expires_in").unwrap_or(DEFAULT_EXPIRE_IN),
    })
}

fn seconds_field(res: &Value, key: &str) -> Option<Duration> {
    res.get(key)
        .and_then(Value::as_u64)
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
}

/// 在二维码 URL 上附加/覆盖 `source` 查询参数（覆盖语义，避免重复参数）。
fn with_source_param(uri: &str) -> String {
    match url::Url::parse(uri) {
        Ok(mut url) => {
            // 先剔除已有 source 键再追加，保证单值。
            let preserved: Vec<(String, String)> = url
                .query_pairs()
                .filter(|(k, _)| k != "source")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            {
                let mut pairs = url.query_pairs_mut();
                pairs.clear();
                for (k, v) in &preserved {
                    pairs.append_pair(k, v);
                }
                pairs.append_pair("source", SOURCE);
            }
            url.into()
        }
        // 非法 URL 原样返回，交由扫码端自然失败。
        Err(_) => uri.to_string(),
    }
}

/// 纯分类：把 poll 响应 JSON 映射为 [`RegisterPoll`]。
///
/// 以 `status` 字段（大写枚举）为准：SUCCESS 需 `client_id` + `client_secret`
/// 同时存在，否则按失败处理；未知/缺失 status 一律视为 Waiting，由上层按
/// interval 继续轮询直至会话超时兜底。
fn classify_poll(res: &Value) -> RegisterPoll {
    let status = res
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_default();
    match status.as_str() {
        "SUCCESS" => {
            let client_id = str_field(res, "client_id");
            let client_secret = str_field(res, "client_secret");
            match (client_id, client_secret) {
                (Some(client_id), Some(client_secret)) => RegisterPoll::Success {
                    client_id,
                    client_secret,
                },
                _ => RegisterPoll::Fail("授权成功但凭证缺失".into()),
            }
        }
        "FAIL" => {
            let reason = str_field(res, "fail_reason").unwrap_or_else(|| "授权失败".into());
            RegisterPoll::Fail(reason)
        }
        "EXPIRED" => RegisterPoll::Expired,
        _ => RegisterPoll::Waiting,
    }
}

fn str_field(res: &Value, key: &str) -> Option<String> {
    res.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 错误响应摘要（截断，避免超长 body 进入日志）。
fn brief(payload: &Value) -> String {
    let text = payload.to_string();
    if text.len() > 200 {
        format!("{}…", &text[..200])
    } else {
        text
    }
}

#[cfg(test)]
#[path = "dingtalk_registration_tests.rs"]
mod tests;
