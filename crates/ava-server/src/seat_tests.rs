//! `seat` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::path::Path;

use ava_harness::transcript::UserPartition;

use super::{SeatOwner, SeatSlot};

fn temp_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ava_seat_{name}_{}", std::process::id()))
}

#[test]
fn seat_binds_uid_and_partition() {
    let root = temp_root("bind");
    let seat = SeatOwner::new(&root, "uid-seat-a").expect("座位构造应成功");
    assert_eq!(seat.uid(), "uid-seat-a");
    assert_eq!(
        seat.partition(),
        &UserPartition::for_user(&root, "uid-seat-a").expect("分区构造应成功"),
    );
    assert_eq!(
        seat.partition().root(),
        root.join("users").join("uid-seat-a"),
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn is_seat_matches_uid_only() {
    let root = temp_root("is_seat");
    let seat = SeatOwner::new(&root, "uid-seat-a").expect("座位构造应成功");
    let same = UserPartition::for_user(&root, "uid-seat-a").expect("分区构造应成功");
    let other = UserPartition::for_user(&root, "uid-seat-b").expect("分区构造应成功");
    assert!(seat.is_seat(&same));
    assert!(!seat.is_seat(&other));
    assert!(!seat.is_seat(&UserPartition::public(&root)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn slot_partition_or_public_falls_back_when_unbound() {
    let root = temp_root("slot_fallback");
    let slot = SeatSlot::new();
    // 未登录：回退公共根（请求期装配语义）。
    assert_eq!(
        slot.partition_or_public(&root),
        UserPartition::public(&root)
    );
    let owner = SeatOwner::new(&root, "uid-seat-a").expect("座位构造应成功");
    assert!(slot.bind(Some(owner)), "首次绑定应返回变更");
    assert_eq!(
        slot.partition_or_public(&root),
        UserPartition::for_user(&root, "uid-seat-a").expect("分区构造应成功"),
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn invalid_uid_is_rejected() {
    let root = temp_root("invalid");
    assert!(SeatOwner::new(&root, "..").is_err());
    assert!(SeatOwner::new(&root, "").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn seat_partition_declares_data_dir() {
    let root: &Path = &temp_root("data_dir");
    let seat = SeatOwner::new(root, "uid-seat-a").expect("座位构造应成功");
    assert_eq!(seat.partition().data_dir(), root);
    let _ = std::fs::remove_dir_all(root);
}
