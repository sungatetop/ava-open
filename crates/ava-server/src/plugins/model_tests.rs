//! `model` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn validate_plugin_version_accepts_semver() {
    assert!(validate_plugin_version("1.0.0").is_ok());
    assert!(validate_plugin_version("0.1.0-beta.1").is_ok());
    assert!(validate_plugin_version("1.0.0+build-5").is_ok());
    assert!(validate_plugin_version("local").is_ok());
}

#[test]
fn validate_plugin_version_rejects_path_traversal() {
    assert!(validate_plugin_version("../evil").is_err());
    assert!(validate_plugin_version("a/b").is_err());
    assert!(validate_plugin_version("a\\b").is_err());
    assert!(validate_plugin_version("..").is_err());
}

#[test]
fn validate_plugin_version_rejects_invalid_chars_and_edges() {
    assert!(validate_plugin_version("").is_err());
    assert!(validate_plugin_version("a b").is_err());
    assert!(validate_plugin_version(".hidden").is_err());
    assert!(validate_plugin_version("trailing.").is_err());
}

#[test]
fn validate_plugin_id_accepts_conventional() {
    assert!(validate_plugin_id("my-plugin").is_ok());
    assert!(validate_plugin_id("org.tool_v2").is_ok());
    assert!(validate_plugin_id("a").is_ok());
}

#[test]
fn validate_plugin_id_rejects_path_traversal() {
    assert!(validate_plugin_id("../evil").is_err());
    assert!(validate_plugin_id("a/b").is_err());
    assert!(validate_plugin_id("a\\b").is_err());
    assert!(validate_plugin_id("..").is_err());
}

#[test]
fn validate_plugin_id_rejects_uppercase_and_whitespace() {
    assert!(validate_plugin_id("MyPlugin").is_err());
    assert!(validate_plugin_id("my plugin").is_err());
    assert!(validate_plugin_id("").is_err());
}

#[test]
fn validate_plugin_id_rejects_leading_trailing_dot() {
    assert!(validate_plugin_id(".hidden").is_err());
    assert!(validate_plugin_id("trailing.").is_err());
}

#[test]
fn plugin_error_codes_are_stable() {
    assert_eq!(PluginError::PathNotFound.code(), "path_not_found");
    assert_eq!(
        PluginError::ManifestParseError {
            message: "x".into()
        }
        .code(),
        "manifest_parse_error"
    );
    assert_eq!(
        PluginError::InvalidId { id: "x".into() }.code(),
        "invalid_id"
    );
    assert_eq!(
        PluginError::McpConfigInvalid {
            message: "x".into()
        }
        .code(),
        "mcp_config_invalid"
    );
    assert_eq!(
        PluginError::DependencyUnsatisfied {
            message: "x".into()
        }
        .code(),
        "dependency_unsatisfied"
    );
    assert_eq!(
        PluginError::MarketplaceBlocked {
            message: "x".into()
        }
        .code(),
        "marketplace_blocked"
    );
}

#[test]
fn plugin_error_display() {
    assert_eq!(
        PluginError::InvalidId { id: "x".into() }.to_string(),
        "invalid plugin id: x"
    );
}

#[test]
fn policy_disabled_skips_server() {
    let policy = PluginMcpPolicy {
        enabled: false,
        enabled_tools: None,
        disabled_tools: None,
    };
    let mut def = ava_harness::mcp::MCPServerDef::default();
    assert!(!policy.apply_to(&mut def));
}

#[test]
fn policy_include_intersects_existing_whitelist() {
    let policy = PluginMcpPolicy {
        enabled: true,
        enabled_tools: Some(vec!["a".into(), "b".into()]),
        disabled_tools: None,
    };
    let mut def = ava_harness::mcp::MCPServerDef {
        include_tools: Some(vec!["a".into(), "c".into()]),
        ..Default::default()
    };
    assert!(policy.apply_to(&mut def));
    // 与已有白名单取交集 → ["a"]。
    assert_eq!(def.include_tools.as_deref(), Some(&["a".to_string()][..]));
}

#[test]
fn policy_include_sets_whitelist_when_none_declared() {
    let policy = PluginMcpPolicy {
        enabled: true,
        enabled_tools: Some(vec!["a".into(), "b".into()]),
        disabled_tools: None,
    };
    let mut def = ava_harness::mcp::MCPServerDef::default();
    assert!(policy.apply_to(&mut def));
    assert_eq!(
        def.include_tools.as_deref(),
        Some(&["a".to_string(), "b".to_string()][..])
    );
}

#[test]
fn policy_exclude_merges_with_existing_blacklist() {
    let policy = PluginMcpPolicy {
        enabled: true,
        enabled_tools: None,
        disabled_tools: Some(vec!["b".into(), "c".into()]),
    };
    let mut def = ava_harness::mcp::MCPServerDef {
        exclude_tools: Some(vec!["a".into()]),
        ..Default::default()
    };
    assert!(policy.apply_to(&mut def));
    // 与已有黑名单合并去重 → [a, b, c]。
    assert_eq!(
        def.exclude_tools.as_deref(),
        Some(&["a".to_string(), "b".to_string(), "c".to_string()][..])
    );
}

#[test]
fn policy_serde_roundtrip_camel_case() {
    let json = r#"{"enabled":false,"enabledTools":["a"],"disabledTools":["b"]}"#;
    let policy: PluginMcpPolicy = serde_json::from_str(json).unwrap();
    assert!(!policy.enabled);
    assert_eq!(
        policy.enabled_tools.as_deref(),
        Some(&["a".to_string()][..])
    );
    assert_eq!(
        policy.disabled_tools.as_deref(),
        Some(&["b".to_string()][..])
    );
}
