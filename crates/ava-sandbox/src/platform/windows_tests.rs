//! `windows` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 含两类：纯函数归因测试 + 真实沙箱行为集成测试（受限 token + ACL 实际生效）。

use super::*;

/// 临时目录（按测试名隔离），测试结束清理。
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_windows_tests_{}_{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn request(mode: SandboxMode, cwd: std::path::PathBuf, command: &str) -> SandboxExecRequest {
    SandboxExecRequest {
        mode,
        program: "powershell".to_string(),
        cwd,
        command: command.to_string(),
    }
}

#[test]
fn denial_marker_matches_win32_and_dotnet_wording() {
    assert!(output_indicates_access_denied("Set-Content : Access to the path 'C:\\x' is denied."));
    assert!(output_indicates_access_denied("Access is denied."));
    assert!(output_indicates_access_denied("bash: line 1: ./x: Permission denied"));
    assert!(output_indicates_access_denied(
        "FullyQualifiedErrorId : GetContentItemUnauthorizedAccessError"
    ));
    assert!(output_indicates_access_denied("对路径“C:\\x”的访问被拒绝。"));
    assert!(output_indicates_access_denied("拒绝访问。"));
    assert!(output_indicates_access_denied("Operation not permitted"));
}

#[test]
fn denial_marker_rejects_normal_failure_output() {
    assert!(!output_indicates_access_denied("boom"));
    assert!(!output_indicates_access_denied("grep: no match found"));
    assert!(!output_indicates_access_denied(""));
    // "PermissionDenied" 归一后无空格，不应误命中（靠 unauthorizedaccess 兜 PS 场景）。
    assert!(!output_indicates_access_denied("+ CategoryInfo : PermissionDenied"));
}

/// WSL 服务实例化被拒的 HRESULT 必须被识别为沙箱拒绝（2026-11-28 E2E 实证：
/// 沙箱内 `bash mv /mnt/c/...` 得到 wsl.exe 的
/// `/Bash/Service/CreateInstance/E_ACCESSDENIED`，因 marker 缺失 + UTF-16 乱码
/// + 外层 PowerShell 包装吃掉退出码，升级通道未触发，agent 只见静默失败）。
#[test]
fn wsl_denial_marker_matches_hresult_in_utf16_padded_output() {
    // 真实 E2E 捕获形态：wsl.exe UTF-16LE 输出按 UTF-8 解码后的 \0 填充乱码。
    let garbled = "\u{0}w\u{0}s\u{0}l\u{0}:\u{0} \u{0}/\u{0}B\u{0}a\u{0}s\u{0}h\u{0}/\u{0}S\u{0}e\u{0}r\u{0}v\u{0}i\u{0}c\u{0}e\u{0}/\u{0}C\u{0}r\u{0}e\u{0}a\u{0}t\u{0}e\u{0}I\u{0}n\u{0}s\u{0}t\u{0}a\u{0}n\u{0}c\u{0}e\u{0}/\u{0}E\u{0}_\u{0}A\u{0}C\u{0}C\u{0}E\u{0}S\u{0}S\u{0}D\u{0}E\u{0}N\u{0}I\u{0}E\u{0}D\u{0}\r\u{0}\u{0}n";
    assert!(output_indicates_wsl_denial(garbled));
    // 修正解码后的干净形态。
    assert!(output_indicates_wsl_denial(
        "wsl: /Bash/Service/CreateInstance/E_ACCESSDENIED"
    ));
    // 正常命令失败（含 denied 字样但非 HRESULT）不得误判。
    assert!(!output_indicates_wsl_denial(
        "mv: cannot stat 'a.txt': No such file or directory"
    ));
    assert!(!output_indicates_wsl_denial(""));
}

/// 沙箱 PS 命令必须真实执行且无启动噪声（回归：曾因把完整 argv join 进
/// `-c` 脚本导致「参数被当脚本、真实命令从未运行」，及 profile/CLM setter
/// 报错污染 stderr）。
#[test]
fn sandboxed_powershell_executes_command_without_startup_noise() {
    let dir = temp_dir("ps_noise");
    let result = run_sandboxed(&request(
        SandboxMode::WorkspaceWrite,
        dir.clone(),
        "Write-Output 'sandbox-ok'",
    ))
    .expect("run_sandboxed");
    assert!(!result.sandbox_denied, "不应误判沙箱拒绝: {result:?}");
    assert!(!result.timed_out);
    assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
    assert!(result.stdout.contains("sandbox-ok"), "stdout: {}", result.stdout);
    // 启动噪声特征：参数被当脚本（-noprofile CommandNotFound）、profile 报错、
    // CLM setter 被禁。
    let stderr_lower = result.stderr.to_lowercase();
    for noise in ["-noprofile", "not recognized", "constrainedlanguage", "propertysetter"] {
        assert!(!stderr_lower.contains(noise), "stderr 含噪声「{noise}」: {}", result.stderr);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 沙箱内的写类 PS 命令（Move-Item）在工作区内必须真实生效，且 stderr 无
/// CLM 报错（回归：ConstrainedLanguage 下 `[Console]::OutputEncoding` setter
/// 被禁导致每次执行都报错）。
#[test]
fn sandboxed_powershell_mutating_command_executes_in_workspace() {
    let dir = temp_dir("ps_move");
    std::fs::write(dir.join("a.txt"), "payload").unwrap();
    let result = run_sandboxed(&request(
        SandboxMode::WorkspaceWrite,
        dir.clone(),
        "Move-Item -Path ./a.txt -Destination ./b.txt",
    ))
    .expect("run_sandboxed");
    assert!(!result.sandbox_denied, "工作区内改名不应被拒: {result:?}");
    assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
    assert!(!result.stderr.to_lowercase().contains("constrainedlanguage"), "stderr: {}", result.stderr);
    assert!(dir.join("b.txt").is_file(), "b.txt 应存在");
    assert!(!dir.join("a.txt").exists(), "a.txt 应已改名");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_write_allows_cwd_file_write() {
    let dir = temp_dir("cwd_write");
    let result = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), "Set-Content -Path ./ok.txt -Value hi")).expect("run_sandboxed");
    assert!(!result.sandbox_denied, "workspace 内写不应被拒: {result:?}");
    assert!(!result.timed_out);
    assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
    assert!(dir.join("ok.txt").is_file(), "文件应已创建");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_write_inherits_ace_to_preexisting_subdir() {
    let dir = temp_dir("inherit");
    // 测试进程先建好子目录（用户 token），验证写 ACE 能继承进既有子树。
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let result =
        run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), "Set-Content -Path ./sub/inner.txt -Value hi")).expect("run_sandboxed");
    assert!(!result.sandbox_denied, "既有子目录内写不应被拒（ACE 继承）: {result:?}");
    assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
    assert!(dir.join("sub").join("inner.txt").is_file(), "文件应已创建");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_write_allows_preexisting_file_modify_and_delete() {
    let dir = temp_dir("modify_delete");
    std::fs::write(dir.join("existing.txt"), "line1").unwrap();
    let append = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), "Add-Content -Path ./existing.txt -Value line2 -NoNewline")).expect("run_sandboxed");
    assert!(!append.sandbox_denied, "既有文件追加不应被拒: {append:?}");
    assert_eq!(append.exit_code, 0, "append stderr: {}", append.stderr);
    assert_eq!(std::fs::read_to_string(dir.join("existing.txt")).unwrap(), "line1line2");
    let remove = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), "Remove-Item -Path ./existing.txt")).expect("run_sandboxed");
    assert!(!remove.sandbox_denied, "工作区内删除不应被拒（临时脚本清理是正常行为）: {remove:?}");
    assert_eq!(remove.exit_code, 0, "remove stderr: {}", remove.stderr);
    assert!(!dir.join("existing.txt").exists(), "文件应已删除");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_write_allows_arbitrary_temp_subdir_write_and_delete() {
    // 写根 = 工作区 + 整个 OS 临时目录（「临时工作目录」口径）：cwd 在工作区、
    // 目标在 temp 既有子树与新建子树中，写/删均应放行——grant_write_acl 的
    // 可继承 ACE 会同步传播到既有后代，新建子项自动继承（SetNamedSecurityInfoW
    // 传播语义，2026-12 实测）。回归：曾仅授权专用 scratch 根 <temp>/ava-scratch，
    // 写 temp 其他子目录被拒。
    let dir = temp_dir("temp_ws");
    let probe_root = std::env::temp_dir().join(format!("ava_sandbox_probe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&probe_root);
    // 测试进程先建既有子树（用户 token），验证授权 temp 根后 ACE 传播到位。
    std::fs::create_dir_all(&probe_root).unwrap();
    // 既有子树：写 + 删。
    let existing = probe_root.join(format!("probe_{}.txt", std::process::id()));
    let write_command = format!("Set-Content -Path '{}' -Value hi", existing.display());
    let write = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), &write_command)).expect("run_sandboxed");
    assert!(!write.sandbox_denied, "temp 既有子树内写不应被拒: {write:?}");
    assert_eq!(write.exit_code, 0, "write stderr: {}", write.stderr);
    assert!(existing.is_file(), "temp 文件应已创建");
    let remove_command = format!("Remove-Item -Path '{}'", existing.display());
    let remove = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), &remove_command)).expect("run_sandboxed");
    assert!(!remove.sandbox_denied, "temp 内删除不应被拒: {remove:?}");
    assert_eq!(remove.exit_code, 0, "remove stderr: {}", remove.stderr);
    assert!(!existing.exists(), "temp 文件应已删除");
    // 新建子树：目录创建 + 内层文件写入（验证可继承 ACE 对新建后代生效）。
    let fresh_sub = probe_root.join("fresh_sub");
    let fresh_command = format!(
        "New-Item -ItemType Directory -Force -Path '{}' | Out-Null; Set-Content -Path '{}' -Value hi",
        fresh_sub.display(),
        fresh_sub.join("inner.txt").display()
    );
    let fresh = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), &fresh_command)).expect("run_sandboxed");
    assert!(!fresh.sandbox_denied, "temp 新建子树写不应被拒: {fresh:?}");
    assert_eq!(fresh.exit_code, 0, "fresh stderr: {}", fresh.stderr);
    assert!(fresh_sub.join("inner.txt").is_file(), "新建子树内文件应已创建");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&probe_root);
}

#[test]
fn workspace_write_denies_outside_cwd_write() {
    // 越界目标取用户主目录根（不在 OS temp 写根内，普通用户可写但受限 token 的
    // logon SID 不在其 DACL 中，写操作应被 OS 拒绝）。
    let dir = temp_dir("ws");
    let home = std::env::var("USERPROFILE").expect("USERPROFILE");
    let outside = std::path::PathBuf::from(home).join(format!("ava_sandbox_test_{}.txt", std::process::id()));
    let command = format!("Set-Content -Path '{}' -Value x", outside.display());
    let result = run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), &command)).expect("run_sandboxed");
    assert!(result.sandbox_denied, "越界写应被沙箱拒绝: {result:?}");
    assert!(!result.timed_out);
    assert!(!outside.exists(), "越界文件不应被创建");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&outside);
}

#[test]
fn workspace_write_normal_failure_not_denied() {
    let dir = temp_dir("normal_fail");
    let result =
        run_sandboxed(&request(SandboxMode::WorkspaceWrite, dir.clone(), "Write-Output boom; exit 3")).expect("run_sandboxed");
    assert!(!result.sandbox_denied, "普通命令失败不应误判为沙箱拒绝: {result:?}");
    assert!(!result.timed_out);
    assert_eq!(result.exit_code, 3);
    assert!(result.stdout.contains("boom"), "stdout: {}", result.stdout);
    let _ = std::fs::remove_dir_all(&dir);
}
