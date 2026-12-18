//! `lib` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::profile::seatbelt_profile;
use ava_toolkit::sandbox::{FileSystemSandboxPolicy, NetworkSandboxPolicy};
use std::path::PathBuf;

#[test]
fn seatbelt_profile_baseline() {
    let fs = FileSystemSandboxPolicy::default();
    let net = NetworkSandboxPolicy::Isolated;
    let p = seatbelt_profile(&fs, &net);
    assert!(p.starts_with("(version 1)(allow default)"));
    assert!(p.contains("(deny network*)"));
}

#[test]
fn seatbelt_profile_writable_roots() {
    let fs = FileSystemSandboxPolicy {
        writable_roots: vec![PathBuf::from("/tmp/ws")],
        ..Default::default()
    };
    let net = NetworkSandboxPolicy::FullAccess;
    let p = seatbelt_profile(&fs, &net);
    assert!(p.contains("(allow file-write* (subpath \"/tmp/ws\"))"));
    assert!(!p.contains("(deny network*)"));
}

#[test]
fn seatbelt_profile_deny_read_and_protected_subpath() {
    let fs = FileSystemSandboxPolicy {
        deny_read_paths: vec![PathBuf::from("/Users/u/.ssh")],
        deny_write_paths: vec![PathBuf::from("/tmp/ws/.git")],
        ..Default::default()
    };
    let net = NetworkSandboxPolicy::Isolated;
    let p = seatbelt_profile(&fs, &net);
    assert!(p.contains("(deny file-read* (subpath \"/Users/u/.ssh\"))"));
    assert!(p.contains("(deny file-write* (subpath \"/tmp/ws/.git\"))"));
}

#[test]
fn seatbelt_profile_read_only_roots_explicit_allow() {
    let fs = FileSystemSandboxPolicy {
        read_only_roots: vec![PathBuf::from("/usr")],
        ..Default::default()
    };
    let p = seatbelt_profile(&fs, &NetworkSandboxPolicy::Isolated);
    assert!(p.contains("(allow file-read* (subpath \"/usr\"))"));
}

#[test]
fn seatbelt_profile_restricted_network_udps_whitelist() {
    let fs = FileSystemSandboxPolicy::default();
    let net = NetworkSandboxPolicy::Restricted {
        blocked_domains: vec!["api.openai.com".into()],
    };
    let p = seatbelt_profile(&fs, &net);
    assert!(p.contains("(deny network*)"));
    assert!(p.contains("(allow network-outbound (literal \"api.openai.com\"))"));
}

#[test]
fn seatbelt_profile_read_only_platform_defaults() {
    let fs = FileSystemSandboxPolicy {
        read_only_roots: vec![
            PathBuf::from("/usr"),
            PathBuf::from("/bin"),
            PathBuf::from("/sbin"),
            PathBuf::from("/System"),
        ],
        ..Default::default()
    };
    let p = seatbelt_profile(&fs, &NetworkSandboxPolicy::Isolated);
    assert!(p.contains("(allow file-read* (subpath \"/usr\"))"));
    assert!(p.contains("(allow file-read* (subpath \"/bin\"))"));
    assert!(p.contains("(allow file-read* (subpath \"/sbin\"))"));
    assert!(p.contains("(allow file-read* (subpath \"/System\"))"));
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_transform_wraps_program_with_sandbox_exec() {
    use super::manager::MacosSeatbeltSandboxManager;
    use ava_toolkit::sandbox::{
        SandboxManager, SandboxTransformRequest, SandboxType, SandboxablePreference,
    };

    let mgr = MacosSeatbeltSandboxManager;
    let req = SandboxTransformRequest {
        program: "/bin/echo".into(),
        args: vec!["hello".into()],
        cwd: Some("/tmp".into()),
        env: vec![("K".into(), "V".into())],
        fs: FileSystemSandboxPolicy::default(),
        net: NetworkSandboxPolicy::Isolated,
        preference: SandboxablePreference::Auto,
    };
    let exec = mgr.transform(req).unwrap();
    assert_eq!(exec.program, "sandbox-exec");
    assert_eq!(exec.args[0], "-f");
    assert_eq!(exec.args[2], "--");
    assert_eq!(exec.args[3], "/bin/echo");
    assert_eq!(exec.args[4], "hello");
    assert_eq!(exec.sandbox, SandboxType::MacosSeatbelt);
}
