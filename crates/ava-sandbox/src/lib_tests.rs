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
fn read_only_denies_file_write() {
    let dir = temp_dir();
    let request = SandboxExecRequest {
        mode: SandboxMode::ReadOnly,
        program: "powershell".to_string(),
        cwd: dir.clone(),
        command: "Set-Content -Path ./denied.txt -Value x".to_string(),
    };
    let result = run_sandboxed(&request).expect("run_sandboxed should succeed");
    assert!(result.sandbox_denied, "expected write denial, got: {result:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
