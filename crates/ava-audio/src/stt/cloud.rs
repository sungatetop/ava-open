//! 云端适配器共享件：HTTP client 构造与上游响应错误映射（design §4.3）。

use crate::stt::SttError;

/// 云端供应商统一 client：连接超时 30s（下载缓慢的镜像同理，对齐 `model_store`）。
pub(crate) fn http_client() -> Result<reqwest::Client, SttError> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| SttError::Network(format!("failed to build http client: {e}")))
}

/// 非成功状态码 → [`SttError`]：401/403 映射鉴权失败，其余按上游协议错误并附带
/// 截断后的响应体（定位供应商差异时最有用）。
pub(crate) fn status_error(status: reqwest::StatusCode, body: &str) -> SttError {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return SttError::Auth(format!("upstream returned {status}"));
    }
    let body = body.trim();
    let body = if body.chars().count() > 300 {
        let truncated: String = body.chars().take(300).collect();
        format!("{truncated}…")
    } else {
        body.to_owned()
    };
    SttError::Upstream(format!("upstream returned {status}: {body}"))
}
