//! `enterprise_auth` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use axum::http::StatusCode;
use serial_test::serial;

use super::{
    map_square_error, normalize_registry_url, parse_auth_response, resolve_login_account,
    validate_enterprise_register, EnterpriseError, SquareAuthResponse,
};

// ---- normalize_registry_url ----

#[test]
#[serial]
fn normalize_trims_and_strips_trailing_slash() {
    assert_eq!(
        normalize_registry_url("  https://square.acme.com/  ").as_deref(),
        Ok("https://square.acme.com")
    );
}

#[test]
#[serial]
fn normalize_prepends_https_when_scheme_missing() {
    assert_eq!(
        normalize_registry_url("square.acme.com").as_deref(),
        Ok("https://square.acme.com")
    );
}

#[test]
#[serial]
fn normalize_keeps_http_and_port() {
    assert_eq!(
        normalize_registry_url("http://127.0.0.1:12340/").as_deref(),
        Ok("http://127.0.0.1:12340")
    );
}

#[test]
#[serial]
fn normalize_keeps_explicit_path_prefix() {
    assert_eq!(
        normalize_registry_url("https://gw.acme.com/square/").as_deref(),
        Ok("https://gw.acme.com/square")
    );
}

#[test]
#[serial]
fn normalize_rejects_non_http_scheme() {
    assert!(normalize_registry_url("ftp://square.acme.com").is_err());
    assert!(normalize_registry_url("javascript:alert(1)").is_err());
}

#[test]
#[serial]
fn normalize_rejects_userinfo() {
    assert!(normalize_registry_url("https://user:pass@square.acme.com").is_err());
    assert!(normalize_registry_url("https://square.acme.com/?email=a@b.com").is_err());
}

#[test]
#[serial]
fn normalize_rejects_path_traversal() {
    assert!(normalize_registry_url("https://square.acme.com/a/../admin").is_err());
}

#[test]
#[serial]
fn normalize_rejects_empty() {
    assert!(normalize_registry_url("").is_err());
    assert!(normalize_registry_url("   ").is_err());
}

// ---- map_square_error（方案 5.6.5 映射表全量） ----

#[test]
#[serial]
fn map_duplicate_identity_to_conflict() {
    assert_eq!(
        map_square_error("该邮箱已被注册"),
        (StatusCode::CONFLICT, "该邮箱已注册，请直接登录".to_string())
    );
    assert_eq!(
        map_square_error("该手机号已被注册"),
        (
            StatusCode::CONFLICT,
            "该手机号已注册，请直接登录".to_string()
        )
    );
}

#[test]
#[serial]
fn map_validation_errors_to_bad_request_verbatim() {
    for message in [
        "邮箱格式不正确",
        "手机号格式不正确",
        "手机号不能为空",
        "密码长度至少 8 位",
        "用户名不能为空",
        "请输入邮箱或手机号",
        "新密码长度至少 8 位",
        "新密码不能与原密码相同",
    ] {
        assert_eq!(
            map_square_error(message),
            (StatusCode::BAD_REQUEST, message.to_string()),
            "message: {message}"
        );
    }
}

#[test]
#[serial]
fn map_credential_error_masks_identity_enumeration() {
    assert_eq!(
        map_square_error("账号或密码错误"),
        (
            StatusCode::UNAUTHORIZED,
            "邮箱或手机号或密码错误".to_string()
        )
    );
    assert_eq!(
        map_square_error("原密码不正确"),
        (StatusCode::UNAUTHORIZED, "原密码不正确".to_string())
    );
}

#[test]
#[serial]
fn map_forbidden_statuses_verbatim() {
    for message in [
        "账号待管理员审批",
        "账号已被禁用",
        "该企业未开放注册，请联系管理员",
    ] {
        assert_eq!(
            map_square_error(message),
            (StatusCode::FORBIDDEN, message.to_string()),
            "message: {message}"
        );
    }
}

#[test]
#[serial]
fn map_session_errors_to_relogin() {
    assert_eq!(
        map_square_error("用户不存在"),
        (
            StatusCode::UNAUTHORIZED,
            "会话已失效，请重新登录".to_string()
        )
    );
    assert_eq!(
        map_square_error("未登录或登录已过期"),
        (
            StatusCode::UNAUTHORIZED,
            "会话已失效，请重新登录".to_string()
        )
    );
    assert_eq!(
        map_square_error("需要管理员权限"),
        (StatusCode::FORBIDDEN, "无权限".to_string())
    );
}

#[test]
#[serial]
fn map_unknown_message_to_bad_gateway_verbatim() {
    assert_eq!(
        map_square_error("某种未知错误"),
        (StatusCode::BAD_GATEWAY, "某种未知错误".to_string())
    );
}

// ---- resolve_login_account ----

#[test]
#[serial]
fn account_takes_precedence_over_email() {
    assert_eq!(
        resolve_login_account(Some("13800000000"), Some("a@b.com")).as_deref(),
        Ok("13800000000")
    );
}

#[test]
#[serial]
fn email_falls_back_when_account_missing() {
    assert_eq!(
        resolve_login_account(None, Some(" a@b.com ")).as_deref(),
        Ok("a@b.com")
    );
    assert_eq!(
        resolve_login_account(Some("   "), Some("a@b.com")).as_deref(),
        Ok("a@b.com")
    );
}

#[test]
#[serial]
fn both_missing_is_rejected_with_square_text() {
    assert_eq!(
        resolve_login_account(None, None).unwrap_err(),
        "请输入邮箱或手机号"
    );
    assert_eq!(
        resolve_login_account(Some("  "), Some("")).unwrap_err(),
        "请输入邮箱或手机号"
    );
}

// ---- square 响应解析（status 分支） ----

#[test]
#[serial]
fn parse_register_pending_outcome() {
    let body: SquareAuthResponse =
        serde_json::from_str(r#"{"status":"pending","user":{"id":"u1","name":"李四","email":"l@x.com","role":"user","status":"pending"},"message":"等待审批"}"#)
            .unwrap();
    let outcome = parse_auth_response(body).unwrap();
    assert!(matches!(outcome, super::SquareAuthOutcome::Pending));
}

#[test]
#[serial]
fn parse_success_outcome() {
    let body: SquareAuthResponse =
        serde_json::from_str(r#"{"status":"success","token":"sq-jwt","user":{"id":"u1","name":"李四","email":"l@x.com","role":"admin","status":"active","phone":"13800000000"}}"#)
            .unwrap();
    match parse_auth_response(body).unwrap() {
        super::SquareAuthOutcome::Success { token, user } => {
            assert_eq!(token, "sq-jwt");
            assert_eq!(user.id, "u1");
            assert_eq!(user.phone.as_deref(), Some("13800000000"));
        }
        super::SquareAuthOutcome::Pending => panic!("expected success"),
    }
}

#[test]
#[serial]
fn parse_error_outcome_maps_to_square_error() {
    let body: SquareAuthResponse =
        serde_json::from_str(r#"{"status":"error","message":"账号或密码错误"}"#).unwrap();
    assert!(matches!(
        parse_auth_response(body),
        Err(EnterpriseError::Square(message)) if message == "账号或密码错误"
    ));
}

// ---- validate_enterprise_register（本地前置校验） ----

#[test]
#[serial]
fn register_validation_accepts_well_formed() {
    assert!(validate_enterprise_register("a@b.com", "13800000000", "long-enough", "李四").is_ok());
}

#[test]
#[serial]
fn register_validation_rejects_malformed_fields() {
    assert_eq!(
        validate_enterprise_register("", "13800000000", "long-enough", "李四").unwrap_err(),
        "邮箱格式不正确"
    );
    assert_eq!(
        validate_enterprise_register("a@b.com", "12345", "long-enough", "李四").unwrap_err(),
        "手机号格式不正确"
    );
    assert_eq!(
        validate_enterprise_register("a@b.com", "", "long-enough", "李四").unwrap_err(),
        "手机号不能为空"
    );
    assert_eq!(
        validate_enterprise_register("a@b.com", "13800000000", "short", "李四").unwrap_err(),
        "密码长度至少 8 位"
    );
    assert_eq!(
        validate_enterprise_register("a@b.com", "13800000000", "long-enough", "  ").unwrap_err(),
        "用户名不能为空"
    );
}
