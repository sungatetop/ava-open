//! `reload` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn bearer_prefix_added_for_plain_token() {
    let out = with_bearer(&[
        ("authorization".into(), "tok-123".into()),
        ("x-custom".into(), "v1".into()),
    ]);
    assert_eq!(
        out,
        vec![
            ("authorization".to_string(), "Bearer tok-123".to_string()),
            ("x-custom".to_string(), "v1".to_string()),
        ]
    );
}

#[test]
fn bearer_prefix_keeps_existing_scheme() {
    let out = with_bearer(&[
        ("Authorization".into(), "Basic dXNlcjpwYXNz".into()),
        ("AUTHORIZATION".into(), "Bearer abc".into()),
    ]);
    assert_eq!(
        out,
        vec![
            ("Authorization".to_string(), "Basic dXNlcjpwYXNz".to_string()),
            ("AUTHORIZATION".to_string(), "Bearer abc".to_string()),
        ]
    );
}

#[test]
fn bearer_prefix_skips_empty_value() {
    let out = with_bearer(&[("authorization".into(), String::new())]);
    assert_eq!(out, vec![("authorization".to_string(), String::new())]);
}

#[test]
fn apply_config_fails_without_init() {
    // 测试进程未调用 init（STATE 未注册）→ 热更新返回错误而非 panic。
    let err = apply_config(&Config::default()).unwrap_err();
    assert!(err.contains("telemetry 未初始化"));
}
