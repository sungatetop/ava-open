//! Windows restricted-token 沙箱真实隔离冒烟测试。
//!
//! 两类验证：
//! 1. 进程内 token 属性：受限 token 的 capability SID / restriction flag
//!    生效（TRAE/CI 沙箱内可跑）。
//! 2. 子进程隔离：受限 token 拉起 cmd，验证端到端隔离（需要
//!    `AVA_SANDBOX_SMOKE_ALLOW_SPAWN=1` 门控；TRAE/CI 等宿主 job 会拦截
//!    restricted-token 进程创建，故默认跳过）。

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::HANDLE;

/// 用当前进程 token 创建只读受限 token。
fn make_restricted_token() -> anyhow::Result<HANDLE> {
    let base = unsafe { ava_windows_sandbox::token::get_current_token_for_restriction() }?;
    let caps = ["S-1-5-32-545"] // BUILTIN\Users
        .iter()
        .map(|s| ava_windows_sandbox::token::CapabilitySid::from_string(s))
        .collect::<Result<Vec<_>, _>>()?;
    let cap_ptrs: Vec<*mut c_void> = caps.iter().map(ava_windows_sandbox::token::CapabilitySid::as_ptr).collect();
    unsafe { ava_windows_sandbox::token::create_readonly_token_with_caps_from(base, &cap_ptrs) }
}

// ---- 进程内 token 属性验证（TRAE/CI 内可跑） ----

#[test]
fn restricted_token_has_capability_sid_and_write_restriction() {
    let token = make_restricted_token().unwrap();

    // 1. capability SID 应该在 token groups 里。
    let groups = unsafe { ava_windows_sandbox::token::token_groups(token, u32::MAX) }.unwrap();
    // S-1-5-32-545（BUILTIN\Users）二进制：rev=1, count=2, auth=5(6字节大端), subauths=[32, 545](小端)
    let users_sid = vec![1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];
    let has_users_sid = groups.iter().any(|g| g.sid == users_sid);
    assert!(has_users_sid, "受限 token 应包含 BUILTIN\\Users capability SID");

    // 2. restriction flag 应该生效：CreateRestrictedToken 产物必须带 restricted
    //    标记（TokenIsRestricted）。不用 TokenElevationType 断言——它反映宿主
    //    启动上下文（UAC 语境）：服务拉起的 CI 进程为 Default(1)、管理员提权
    //    进程为 Full(2)、普通用户为 Limited(3)，与本测试的限制性无关。
    let mut restricted: u32 = 0;
    let mut needed: u32 = 0;
    let ok = unsafe {
        windows_sys::Win32::Security::GetTokenInformation(
            token,
            windows_sys::Win32::Security::TokenIsRestricted,
            &mut restricted as *mut u32 as *mut c_void,
            4,
            &mut needed,
        )
    };
    assert_ne!(ok, 0, "GetTokenInformation(TokenIsRestricted) 失败");
    assert_ne!(
        restricted, 0,
        "CreateRestrictedToken 产物应为 restricted token"
    );
}

// ---- 子进程隔离验证（需要 AVA_SANDBOX_SMOKE_ALLOW_SPAWN=1） ----

fn spawn_tests_enabled() -> bool {
    std::env::var("AVA_SANDBOX_SMOKE_ALLOW_SPAWN").is_ok()
}

/// 用受限 token 拉起 `cmd /c <script>`，返回 (stdout, exit_code)。
fn run_restricted(script: &str, cwd: &Path) -> anyhow::Result<(String, u32)> {
    let token = make_restricted_token()?;
    let cmdline = format!("cmd.exe /c {script}");
    let proc = unsafe {
        ava_windows_sandbox::process::spawn_sandboxed_process(token, &cmdline, cwd, None)
    }?;
    // Safety: token/句柄均由 spawn_sandboxed_process 刚返回，本函数独占持有。
    let code = unsafe { ava_windows_sandbox::process::wait_for_process(proc.h_process)? };
    let out = unsafe { ava_windows_sandbox::process::read_output(proc.h_output_read)? };
    Ok((out, code))
}

/// 基线：不用受限 token，直接拉起 cmd，验证 spawn 链路本身没问题。
#[test]
fn baseline_spawn_with_current_token() {
    let tmp = tempfile::tempdir().unwrap();
    let out = std::process::Command::new("cmd.exe")
        .args(["/c", "echo baseline"])
        .current_dir(tmp.path())
        .output()
        .expect("baseline spawn");
    assert!(out.status.success(), "baseline cmd 应成功: {out:?}");
}

#[test]
fn restricted_token_process_spawns() {
    if !spawn_tests_enabled() {
        eprintln!("skip: set AVA_SANDBOX_SMOKE_ALLOW_SPAWN=1 to enable spawn smoke tests");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (out, code) = run_restricted("echo hi", tmp.path()).unwrap();
    assert_eq!(code, 0, "受限进程应能成功拉起并退出，stdout={out:?}");
    assert!(out.contains("hi"), "stdout 应包含 'hi'，实际 {out:?}");
}

#[test]
fn denied_write_outside_writable_roots() {
    if !spawn_tests_enabled() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let protected = tmp.path().join("protected.txt");
    std::fs::write(&protected, b"baseline").unwrap();
    let (out, code) = run_restricted(
        &format!("echo x > \"{}\"", protected.display()),
        tmp.path(),
    )
    .unwrap();
    assert_ne!(code, 0, "deny-write 应当让写路径失败，stdout={out:?}");
}

#[test]
fn denied_read_outside_readable_roots() {
    if !spawn_tests_enabled() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join("secret.txt");
    std::fs::write(&secret, b"topsecret").unwrap();
    let (out, code) = run_restricted(
        &format!("type \"{}\"", secret.display()),
        tmp.path(),
    )
    .unwrap();
    assert_ne!(code, 0, "deny-read 应当让读路径失败，stdout={out:?}");
}
