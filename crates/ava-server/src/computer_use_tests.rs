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

#[test]
#[serial]
fn defaults_to_disabled() {
    let root = tmp("default");
    let s = ComputerUseSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(!s.enabled());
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
