//! `welcome` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use serial_test::serial;

#[test]
fn legacy_welcome_json_without_workspace_path_deserializes() {
    // 旧版 welcome.json 无 workspace_path 字段：serde(default) 兼容为 None。
    let legacy = r#"{"greeting":"g","actions":[{"title":"t","prompt":"p"}],
        "generated_at":"2026-01-01T00:00:00Z","fingerprint":"fp","recent_greetings":[]}"#;
    let d: WelcomeData = serde_json::from_str(legacy).unwrap();
    assert_eq!(d.actions[0].workspace_path, None);
}

#[test]
fn truncate_chars_respects_char_boundaries() {
    assert_eq!(truncate_chars("短", 5), "短");
    assert_eq!(truncate_chars("一二三四五六", 3), "一二三…");
}

#[test]
#[serial]
fn generating_flag_keyed_by_user_partition() {
    let dir = std::env::temp_dir().join(format!("ava_welcome_flag_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let service = Arc::new(WelcomeService::new(
        Arc::new(std::sync::Mutex::new(
            crate::providers::router::ProviderRouter::new(),
        )),
        "test-model".into(),
    ));

    let owner_a = crate::seat::SeatOwner::new(&dir, "uid-welcome-a").unwrap();
    let flag_a = service.generating_flag(owner_a.partition());

    let owner_b = crate::seat::SeatOwner::new(&dir, "uid-welcome-b").unwrap();
    let flag_b = service.generating_flag(owner_b.partition());

    assert!(
        !Arc::ptr_eq(&flag_a, &flag_b),
        "不同用户分区应各持独立 CAS 标记"
    );

    assert!(
        Arc::ptr_eq(&flag_a, &service.generating_flag(owner_a.partition())),
        "同一用户应复用同一标记"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
