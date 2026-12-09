//! `lib` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::path::PathBuf;

use super::*;

/// 临时目录：`ava_lib_tests_<pid>`，测试结束清理。
fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_lib_tests_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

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
