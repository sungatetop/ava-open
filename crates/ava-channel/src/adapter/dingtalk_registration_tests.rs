//! `dingtalk_registration` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn parse_begin_full_response() {
    let res = json!({
        "device_code": "dvc-123",
        "verification_uri_complete": "https://login.dingtalk.com/app/registration?code=xyz",
        "interval": 3,
        "expires_in": 600,
    });
    let begin = parse_begin(&res).unwrap();
    assert_eq!(begin.device_code, "dvc-123");
    assert_eq!(begin.interval, Duration::from_secs(3));
    assert_eq!(begin.expire_in, Duration::from_secs(600));
    assert_eq!(
        begin.qr_url,
        "https://login.dingtalk.com/app/registration?code=xyz&source=DING_DSH"
    );
}

#[test]
fn parse_begin_defaults_when_fields_absent() {
    let res = json!({
        "device_code": "dvc-123",
        "verification_uri_complete": "https://login.dingtalk.com/x",
    });
    let begin = parse_begin(&res).unwrap();
    assert_eq!(begin.interval, DEFAULT_POLL_INTERVAL);
    assert_eq!(begin.expire_in, DEFAULT_EXPIRE_IN);
}

#[test]
fn parse_begin_rejects_missing_fields() {
    let res = json!({ "device_code": "dvc-123" });
    let err = parse_begin(&res).unwrap_err();
    assert!(err.to_string().contains("verification_uri_complete"));

    // 空串 / 非正数秒同样按缺省或缺失处理。
    let res = json!({ "device_code": "", "verification_uri_complete": "u" });
    assert!(parse_begin(&res).is_err());
    let res = json!({
        "device_code": "d",
        "verification_uri_complete": "u",
        "interval": 0,
        "expires_in": 0,
    });
    let begin = parse_begin(&res).unwrap();
    assert_eq!(begin.interval, DEFAULT_POLL_INTERVAL);
    assert_eq!(begin.expire_in, DEFAULT_EXPIRE_IN);
}

#[test]
fn with_source_param_appends_and_overrides() {
    assert_eq!(
        with_source_param("https://login.dingtalk.com/x?a=1"),
        "https://login.dingtalk.com/x?a=1&source=DING_DSH"
    );
    // 已有 source 被覆盖为单值。
    assert_eq!(
        with_source_param("https://login.dingtalk.com/x?source=OTHER"),
        "https://login.dingtalk.com/x?source=DING_DSH"
    );
    // 非法 URL 原样返回。
    assert_eq!(with_source_param("not a url"), "not a url");
}

#[test]
fn classify_poll_success() {
    assert_eq!(
        classify_poll(&json!({
            "status": "SUCCESS",
            "client_id": "ding123",
            "client_secret": "sec-xyz",
        })),
        RegisterPoll::Success {
            client_id: "ding123".into(),
            client_secret: "sec-xyz".into(),
        }
    );
    // 大小写与空白容错。
    assert_eq!(
        classify_poll(&json!({
            "status": " success ",
            "client_id": "ding123",
            "client_secret": "sec-xyz",
        })),
        RegisterPoll::Success {
            client_id: "ding123".into(),
            client_secret: "sec-xyz".into(),
        }
    );
}

#[test]
fn classify_poll_success_without_credentials_is_fail() {
    assert_eq!(
        classify_poll(&json!({ "status": "SUCCESS" })),
        RegisterPoll::Fail("授权成功但凭证缺失".into())
    );
    assert_eq!(
        classify_poll(&json!({ "status": "SUCCESS", "client_id": "ding123" })),
        RegisterPoll::Fail("授权成功但凭证缺失".into())
    );
}

#[test]
fn classify_poll_error_states() {
    assert_eq!(
        classify_poll(&json!({ "status": "FAIL", "fail_reason": "user rejected" })),
        RegisterPoll::Fail("user rejected".into())
    );
    assert_eq!(classify_poll(&json!({ "status": "FAIL" })), RegisterPoll::Fail("授权失败".into()));
    assert_eq!(classify_poll(&json!({ "status": "EXPIRED" })), RegisterPoll::Expired);
}

#[test]
fn classify_poll_unknown_status_is_waiting() {
    // WAITING / 未知状态码 / 缺失 status 一律按 Waiting 兜底。
    assert_eq!(classify_poll(&json!({ "status": "WAITING" })), RegisterPoll::Waiting);
    assert_eq!(classify_poll(&json!({ "status": "SOMETHING_ELSE" })), RegisterPoll::Waiting);
    assert_eq!(classify_poll(&json!({})), RegisterPoll::Waiting);
}

#[test]
fn seconds_field_zero_is_treated_as_absent() {
    let res = json!({ "interval": 0 });
    assert_eq!(seconds_field(&res, "interval"), None);
}
