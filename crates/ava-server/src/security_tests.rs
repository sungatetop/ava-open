//! `security` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::time::Duration;

#[test]
fn origin_allowed_accepts_webview_and_localhost() {
    assert!(origin_allowed(Some("tauri://localhost")));
    assert!(origin_allowed(Some("http://localhost:1420")));
    assert!(origin_allowed(Some("https://127.0.0.1:8765")));
    assert!(origin_allowed(Some("http://tauri.localhost")));
    assert!(origin_allowed(None)); // 非浏览器
    assert!(origin_allowed(Some("")));
}

#[test]
fn origin_allowed_rejects_arbitrary_sites() {
    assert!(!origin_allowed(Some("https://evil.example.com")));
    assert!(!origin_allowed(Some("https://attacker.io")));
    assert!(!origin_allowed(Some("http://192.168.1.1:9999")));
}

#[test]
fn parse_extra_origins_trims_and_skips_empty() {
    let raw = " chrome-extension://abc , ,,chrome-extension://def ";
    assert_eq!(
        parse_extra_origins(raw),
        vec![
            "chrome-extension://abc".to_string(),
            "chrome-extension://def".to_string()
        ]
    );
    assert!(parse_extra_origins("").is_empty());
}

#[test]
fn origin_allowed_with_accepts_injected_extension_origin() {
    let extra = vec!["chrome-extension://abcdefabcdef".to_string()];
    assert!(origin_allowed_with(
        Some("chrome-extension://abcdefabcdef"),
        &extra
    ));
    assert!(origin_allowed_with(
        Some("  chrome-extension://abcdefabcdef  "),
        &extra
    ));
    // 未注入时扩展 Origin 仍被拒绝
    assert!(!origin_allowed_with(
        Some("chrome-extension://abcdefabcdef"),
        &[]
    ));
    // 注入的其它来源不越界放行
    assert!(!origin_allowed_with(
        Some("https://evil.example.com"),
        &extra
    ));
}

#[test]
fn rate_limiter_enforces_window() {
    let limiter = RateLimiter::new(2, Duration::from_secs(10));
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(!limiter.allow()); // 超过窗口计数
}

#[test]
fn payload_limits_enforced() {
    assert!(validate_message_payload("hi", 0).is_ok());
    let big = "x".repeat(MAX_MESSAGE_TEXT_CHARS + 1);
    assert!(validate_message_payload(&big, 0).is_err());
    assert!(validate_message_payload("hi", MAX_ATTACHMENTS_BYTES + 1).is_err());
}
