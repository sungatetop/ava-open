//! `host` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn sub_agent_permission_defaults_to_inherit() {
    assert_eq!(SubAgentPermission::default(), SubAgentPermission::Inherit);
}

#[test]
fn sub_agent_options_deserializes_without_permission_field() {
    // 向后兼容：旧 transcript / 前端载荷缺省 permission 字段时按 Inherit 处理。
    let opts: SubAgentOptions = serde_json::from_str(r#"{"agent_type":"worker"}"#).unwrap();
    assert_eq!(opts.permission, SubAgentPermission::Inherit);
    assert_eq!(opts.agent_type.as_deref(), Some("worker"));
}

#[test]
fn sub_agent_options_roundtrips_permission() {
    let opts = SubAgentOptions { permission: SubAgentPermission::Trusted, ..Default::default() };
    let json = serde_json::to_string(&opts).unwrap();
    let back: SubAgentOptions = serde_json::from_str(&json).unwrap();
    assert_eq!(back.permission, SubAgentPermission::Trusted);
}