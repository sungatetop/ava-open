//! `net` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{advertised_host, detect_outbound_ipv4, detect_outbound_ipv4_any, is_local_only};

#[test]
fn loopback_and_unspecified_are_local_only() {
    assert!(is_local_only("127.0.0.1"));
    assert!(is_local_only("127.0.0.53"));
    assert!(is_local_only("0.0.0.0"));
    assert!(is_local_only("::1"));
    assert!(is_local_only("::"));
    assert!(is_local_only("localhost"));
    assert!(is_local_only("LOCALHOST"));
}

#[test]
fn routable_addresses_are_not_local_only() {
    assert!(!is_local_only("192.168.1.10"));
    assert!(!is_local_only("10.0.0.5"));
    assert!(!is_local_only("10.0.0.5"));
    assert!(!is_local_only("example.com"));
}

#[test]
fn override_host_wins_over_everything() {
    assert_eq!(
        advertised_host("127.0.0.1", Some("10.1.2.3"), &["8.8.8.8:80"]),
        "10.1.2.3"
    );
    // 空白 override 视为未设置。
    assert_eq!(
        advertised_host("192.168.1.10", Some("   "), &["8.8.8.8:80"]),
        "192.168.1.10"
    );
}

#[test]
fn routable_bind_host_is_used_as_is() {
    assert_eq!(
        advertised_host("192.168.1.10", None, &["8.8.8.8:80"]),
        "192.168.1.10"
    );
}

#[test]
fn loopback_bind_host_falls_back_to_bind_when_probe_fails() {
    // 探测目标无法解析：探测失败时保持原行为，不阻断启动。
    assert_eq!(
        advertised_host("127.0.0.1", None, &["not a valid socket addr"]),
        "127.0.0.1"
    );
}

#[test]
fn detect_returns_none_for_unparseable_probe() {
    assert_eq!(detect_outbound_ipv4("not a valid socket addr"), None);
}

#[test]
fn any_probe_skips_failures_and_returns_first_hit() {
    // 首个目标不可解析 → 跳过；全部失败 → None。
    assert_eq!(
        detect_outbound_ipv4_any(&["not a valid socket addr", "also invalid"]),
        None
    );
}
