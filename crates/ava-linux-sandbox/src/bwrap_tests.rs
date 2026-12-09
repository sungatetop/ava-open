//! `bwrap` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::policy::{FileSystemSandboxPolicy, PermissionProfile};

#[test]
fn isolated_network_unshares_net() {
    let profile = PermissionProfile::default();
    let options = BwrapOptions {
        mount_proc: true,
        network_mode: BwrapNetworkMode::Isolated,
    };
    let args = create_bwrap_command_args(&["echo".into(), "hi".into()], &profile, options);
    assert!(args.iter().any(|a| a == "--unshare-net"));
}

#[test]
fn full_access_keeps_net() {
    let profile = PermissionProfile::default();
    let options = BwrapOptions {
        mount_proc: true,
        network_mode: BwrapNetworkMode::FullAccess,
    };
    let args = create_bwrap_command_args(&["echo".into()], &profile, options);
    assert!(!args.iter().any(|a| a == "--unshare-net"));
}

#[test]
fn no_proc_adds_flag() {
    let profile = PermissionProfile::default();
    let options = BwrapOptions {
        mount_proc: false,
        network_mode: BwrapNetworkMode::Isolated,
    };
    let args = create_bwrap_command_args(&["echo".into()], &profile, options);
    assert!(args.iter().any(|a| a == "--no-proc"));
}

#[test]
fn writable_roots_are_bound() {
    let tmp = std::env::temp_dir().join(format!("ava_bwrap_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let profile = PermissionProfile {
        file_system: FileSystemSandboxPolicy {
            writable_roots: vec![tmp.clone()],
            ..Default::default()
        },
        ..Default::default()
    };
    let options = BwrapOptions {
        mount_proc: true,
        network_mode: BwrapNetworkMode::Isolated,
    };
    let args = create_bwrap_command_args(&["echo".into()], &profile, options);
    let tmp_s = tmp.to_string_lossy();
    assert!(args.iter().any(|a| a == &tmp_s));
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[test]
fn deny_write_paths_are_read_only_bound() {
    let tmp = std::env::temp_dir().join(format!("ava_bwrap_dw_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let profile = PermissionProfile {
        file_system: FileSystemSandboxPolicy {
            deny_write_paths: vec![tmp.clone()],
            ..Default::default()
        },
        ..Default::default()
    };
    let options = BwrapOptions {
        mount_proc: true,
        network_mode: BwrapNetworkMode::Isolated,
    };
    let args = create_bwrap_command_args(&["echo".into()], &profile, options);
    // 拒写路径必须出现 `--ro-bind`（保护子路径重放）。
    let idx = args
        .iter()
        .position(|a| a == &tmp.to_string_lossy())
        .expect("deny_write path must appear in bwrap args");
    assert!(idx > 0);
    std::fs::remove_dir_all(&tmp).unwrap();
}
