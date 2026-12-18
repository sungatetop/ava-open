//! `computer_use` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::fs;

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_computer_use_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 未登录座位 → 公共分区（即数据根目录）。
fn public_of(root: &std::path::Path) -> UserPartition {
    UserPartition::public(root)
}

#[test]
#[serial]
fn defaults_to_disabled() {
    let root = tmp("default");
    let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(!s.enabled());
    assert!(!s.system_input_enabled());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn set_and_persist() {
    let root = tmp("persist");
    {
        let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
        s.set_enabled(true).unwrap();
        assert!(s.enabled());
    }
    // 重新加载（新实例）从磁盘读取已持久化状态。
    let s2 = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s2.enabled());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn switches_are_independent_and_persisted() {
    // ADR-002 D1：两开关互不清除；各自独立落盘并经新实例复读。
    let root = tmp("switches");
    let partition = public_of(&root);
    {
        let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
        s.set_enabled_in(&partition, true).unwrap();
        s.set_system_input_enabled_in(&partition, true).unwrap();
        // 再次写 enabled 不得清掉 system_input_enabled。
        s.set_enabled_in(&partition, false).unwrap();
        assert!(!s.enabled_in(&partition));
        assert!(s.system_input_enabled_in(&partition));
    }
    let s2 = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(!s2.enabled_in(&partition));
    assert!(s2.system_input_enabled_in(&partition));

    // 反向：写 system_input_enabled 不得清掉 enabled。
    s2.set_enabled_in(&partition, true).unwrap();
    s2.set_system_input_enabled_in(&partition, false).unwrap();
    assert!(s2.enabled_in(&partition));
    assert!(!s2.system_input_enabled_in(&partition));
    let s3 = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s3.enabled_in(&partition));
    assert!(!s3.system_input_enabled_in(&partition));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn preview_enabled_defaults_to_true() {
    // ADR-015 D9：预览默认开启（仅展示已授权命中窗口画面，不产生输入）。
    let root = tmp("preview_default");
    let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    let partition = public_of(&root);
    assert!(s.preview_enabled_in(&partition));
    assert!(s.preview_enabled());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn legacy_file_without_preview_enabled_defaults_to_true() {
    // 旧配置只含 `enabled`：preview_enabled 缺字段按 true 解析（自然升级）。
    let root = tmp("preview_legacy");
    fs::write(
        root.join("computer-use-settings.json"),
        r#"{ "enabled": true, "system_input_enabled": true }"#,
    )
    .unwrap();
    let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    let partition = public_of(&root);
    assert!(s.enabled_in(&partition));
    assert!(s.system_input_enabled_in(&partition));
    assert!(s.preview_enabled_in(&partition));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn set_preview_enabled_persists_and_preserves_others() {
    // preview_enabled 独立落盘；写它不清掉既有开关，写其他开关不清掉它。
    let root = tmp("preview_switch");
    let partition = public_of(&root);
    {
        let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
        s.set_enabled_in(&partition, true).unwrap();
        s.set_system_input_enabled_in(&partition, true).unwrap();
        s.set_preview_enabled_in(&partition, false).unwrap();
        assert!(s.enabled_in(&partition));
        assert!(s.system_input_enabled_in(&partition));
        assert!(!s.preview_enabled_in(&partition));
    }
    let s2 = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s2.enabled_in(&partition));
    assert!(s2.system_input_enabled_in(&partition));
    assert!(!s2.preview_enabled_in(&partition));
    // 再写 system_input_enabled 不得清掉 preview_enabled。
    s2.set_system_input_enabled_in(&partition, false).unwrap();
    assert!(!s2.preview_enabled_in(&partition));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn legacy_file_without_system_input_defaults_to_disabled() {
    // 旧配置只含 `enabled`：读入后 system_input_enabled 按 false 解析（迁移降级）。
    let root = tmp("legacy");
    fs::write(
        root.join("computer-use-settings.json"),
        r#"{ "enabled": true }"#,
    )
    .unwrap();
    let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    let partition = public_of(&root);
    assert!(s.enabled_in(&partition));
    assert!(!s.system_input_enabled_in(&partition));
    let _ = fs::remove_dir_all(&root);
}
