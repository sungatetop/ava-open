//! `mod` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// Windows-only：`get_platform_sandbox` 在 Windows 返回受限令牌实现，
/// 其余平台（缺省放行）不产生 WindowsRestrictedToken。
#[cfg(windows)]
#[test]
fn noop_transform_passes_through() {
    let sb = get_platform_sandbox();
    let req = SandboxTransformRequest {
        program: "powershell.exe".into(),
        args: vec!["-Command".into(), "echo hi".into()],
        cwd: Some("c:\\ws".into()),
        env: vec![("K".into(), "V".into())],
        fs: FileSystemSandboxPolicy::default(),
        net: NetworkSandboxPolicy::default(),
        preference: SandboxablePreference::Auto,
    };
    let exec = sb.transform(req).unwrap();
    assert_eq!(exec.program, "powershell.exe");
    assert_eq!(exec.args, vec!["-Command", "echo hi"]);
    assert_eq!(exec.cwd.as_deref(), Some("c:\\ws"));
    assert_eq!(exec.sandbox, SandboxType::WindowsRestrictedToken);
    assert_eq!(sb.sandbox_type(), SandboxType::WindowsRestrictedToken);
}

#[test]
fn denial_keywords_detection() {
    let denied = is_likely_sandbox_denied(
        SandboxType::WindowsRestrictedToken,
        1,
        "Access is denied: permission denied",
        "",
    );
    assert!(denied);

    let not_denied = is_likely_sandbox_denied(SandboxType::None, 1, "any", "");
    assert!(!not_denied);

    let quick_reject = is_likely_sandbox_denied(SandboxType::None, 127, "", "");
    assert!(!quick_reject);

    let sigsys = is_likely_sandbox_denied(SandboxType::LinuxSeccomp, 128 + 31, "", "");
    assert!(sigsys);
}
