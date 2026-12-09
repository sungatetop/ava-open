//! `feishu_registration` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn domain_accounts_base_url() {
    assert_eq!(Domain::Feishu.accounts_base_url(), FEISHU_ACCOUNTS_URL);
    assert_eq!(Domain::Lark.accounts_base_url(), LARK_ACCOUNTS_URL);
    assert_eq!(Domain::from(TenantBrand::Lark), Domain::Lark);
    assert_eq!(Domain::from(TenantBrand::Feishu), Domain::Feishu);
}

#[test]
fn parse_begin_full_response() {
    let res = json!({
        "device_code": "dvc-123",
        "verification_uri_complete": "https://open.feishu.cn/page/launcher?user_code=ABCD-EFGH&from=sdk",
        "user_code": "ABCD-EFGH",
        "interval": 3,
        "expire_in": 600,
    });
    let begin = parse_begin(&res).unwrap();
    assert_eq!(begin.device_code, "dvc-123");
    assert_eq!(begin.user_code, "ABCD-EFGH");
    assert_eq!(begin.interval, Duration::from_secs(3));
    assert_eq!(begin.expire_in, Duration::from_secs(600));
}

#[test]
fn parse_begin_defaults_when_fields_absent() {
    let res = json!({
        "device_code": "dvc-123",
        "verification_uri_complete": "https://open.feishu.cn/x",
        "user_code": "ABCD-EFGH",
    });
    let begin = parse_begin(&res).unwrap();
    assert_eq!(begin.interval, DEFAULT_POLL_INTERVAL);
    assert_eq!(begin.expire_in, DEFAULT_EXPIRE_IN);
}

#[test]
fn parse_begin_rejects_missing_fields() {
    let res = json!({ "device_code": "dvc-123", "user_code": "ABCD-EFGH" });
    let err = parse_begin(&res).unwrap_err();
    assert!(err.to_string().contains("verification_uri_complete"));

    // 空串 / 非正数秒同样按缺省或缺失处理。
    let res = json!({ "device_code": "", "verification_uri_complete": "u", "user_code": "c" });
    assert!(parse_begin(&res).is_err());
    let res = json!({
        "device_code": "d",
        "verification_uri_complete": "u",
        "user_code": "c",
        "interval": 0,
        "expire_in": 0,
    });
    let begin = parse_begin(&res).unwrap();
    assert_eq!(begin.interval, DEFAULT_POLL_INTERVAL);
    assert_eq!(begin.expire_in, DEFAULT_EXPIRE_IN);
}

#[test]
fn classify_poll_success_with_lark_brand() {
    let res = json!({
        "client_id": "cli_a1",
        "client_secret": "sec-xyz",
        "user_info": { "open_id": "ou_1", "tenant_brand": "lark" },
    });
    assert_eq!(
        classify_poll(&res),
        RegisterPoll::Success {
            app_id: "cli_a1".into(),
            app_secret: "sec-xyz".into(),
            open_id: Some("ou_1".into()),
            tenant_brand: TenantBrand::Lark,
        }
    );
}

#[test]
fn classify_poll_success_defaults_brand_to_feishu() {
    let res = json!({ "client_id": "cli_a1", "client_secret": "sec-xyz" });
    assert_eq!(
        classify_poll(&res),
        RegisterPoll::Success {
            app_id: "cli_a1".into(),
            app_secret: "sec-xyz".into(),
            open_id: None,
            tenant_brand: TenantBrand::Feishu,
        }
    );
}

#[test]
fn classify_poll_error_states() {
    assert_eq!(classify_poll(&json!({ "error": "authorization_pending" })), RegisterPoll::Pending);
    assert_eq!(classify_poll(&json!({ "error": "slow_down" })), RegisterPoll::SlowDown);
    assert_eq!(classify_poll(&json!({ "error": "access_denied" })), RegisterPoll::Denied);
    assert_eq!(classify_poll(&json!({ "error": "expired_token" })), RegisterPoll::Expired);
    // 未知错误码与空响应按 pending 处理（上层以超时兜底）。
    assert_eq!(classify_poll(&json!({ "error": "unknown_error" })), RegisterPoll::Pending);
    assert_eq!(classify_poll(&json!({})), RegisterPoll::Pending);
}
