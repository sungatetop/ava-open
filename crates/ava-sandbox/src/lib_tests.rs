//! `lib` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 测试全部依赖 Windows-only 沙箱实现（其余平台 `run_sandboxed` 返回 Err），
//! 各测试与临时目录 helper 仅在 Windows 编译。

#[cfg(windows)]
use super::*;

/// 临时目录：`ava_lib_tests_<pid>`，测试结束清理。
#[cfg(windows)]
fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_lib_tests_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(windows)]
#[test]
fn read_only_executes_read_command() {
    let dir = temp_dir();
    let request = SandboxExecRequest {
        mode: SandboxMode::ReadOnly,
        program: "powershell".to_string(),
        cwd: dir.clone(),
        command: "Write-Output hello-sandbox".to_string(),
    };
    let result = run_sandboxed(&request).expect("run_sandboxed should succeed");
    assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
    assert!(result.stdout.contains("hello-sandbox"), "stdout: {}", result.stdout);
    assert!(!result.sandbox_denied);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn read_only_denies_file_write_outside_temp() {
    // OS 临时目录整体按「临时工作目录」豁免：workspace-write 授其写 ACL 且持久
    // 生效，ReadOnly 模式下 temp 内写不再被 OS 拒绝。只读拒绝测试目标取用户
    // 主目录根（temp 之外）。
    let dir = temp_dir();
    let home = std::env::var("USERPROFILE").expect("USERPROFILE");
    let target = std::path::PathBuf::from(home).join(format!("ava_lib_ro_denied_{}.txt", std::process::id()));
    let request = SandboxExecRequest {
        mode: SandboxMode::ReadOnly,
        program: "powershell".to_string(),
        cwd: dir.clone(),
        command: format!("Set-Content -Path '{}' -Value x", target.display()),
    };
    let result = run_sandboxed(&request).expect("run_sandboxed should succeed");
    assert!(result.sandbox_denied, "expected write denial, got: {result:?}");
    assert!(!target.exists(), "temp 外文件不应被创建");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&target);
}
