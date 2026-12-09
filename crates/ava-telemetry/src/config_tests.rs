//! `config` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn file(enabled: bool, endpoint: &str, ratio: Option<f64>) -> TelemetryFileConfig {
    TelemetryFileConfig {
        enabled,
        otlp_endpoint: endpoint.into(),
        otlp_headers: vec![("x-custom".into(), "v1".into())],
        sample_ratio: ratio,
    }
}

#[test]
fn file_only_applies_when_env_absent() {
    let cfg = Config::merge(EnvOverrides::default(), Some(&file(true, "http://oo:5080/api/default", Some(0.5))));
    assert!(cfg.enabled);
    assert_eq!(cfg.otlp_endpoint.as_deref(), Some("http://oo:5080/api/default"));
    assert_eq!(cfg.sample_ratio, 0.5);
    assert_eq!(cfg.otlp_headers, vec![("x-custom".to_string(), "v1".to_string())]);
}

#[test]
fn env_overrides_file() {
    let env = EnvOverrides {
        endpoint: Some("http://env:4318".into()),
        headers: Some(vec![("Authorization".into(), "Basic env".into())]),
        sample_ratio: Some(0.1),
        enabled: Some(false),
    };
    let cfg = Config::merge(env, Some(&file(true, "http://oo:5080", Some(0.9))));
    assert!(!cfg.enabled, "env 显式关闭优先于文件开启");
    assert_eq!(cfg.otlp_endpoint.as_deref(), Some("http://env:4318"));
    assert_eq!(cfg.sample_ratio, 0.1);
    assert_eq!(cfg.otlp_headers, vec![("Authorization".to_string(), "Basic env".to_string())]);
}

#[test]
fn disabled_file_yields_default_off() {
    let cfg = Config::merge(EnvOverrides::default(), None);
    assert!(!cfg.enabled);
    assert_eq!(cfg.otlp_endpoint, None);
    assert_eq!(cfg.sample_ratio, 1.0);
}

#[test]
fn file_enabled_without_endpoint_stays_off() {
    // 开关开启但 endpoint 为空：不构成可导出配置，endpoint 仍为 None。
    let cfg = Config::merge(EnvOverrides::default(), Some(&file(true, "", None)));
    assert_eq!(cfg.otlp_endpoint, None);
}

#[test]
fn parse_header_pairs_basic() {
    let pairs = parse_header_pairs("a: 1 , b:2, invalid");
    assert_eq!(pairs, vec![("a".to_string(), "1".to_string()), ("b".to_string(), "2".to_string())]);
}
