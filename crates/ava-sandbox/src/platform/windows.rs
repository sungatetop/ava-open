//! Windows 沙箱执行器：真实 OS 隔离（受限 token + 路径 ACL + Job Object）。
//!
//! 策略（对齐 dsh `SandboxMode` 执行时强制）：
//! - `read-only`：受限 token（`WRITE_RESTRICTED` + 禁最高权限）+ 默认 DACL 仅授
//!   logon/everyone 只读，OS temp 之外的文件写被 OS 拒绝 → `sandbox_denied`
//!   （OS temp 根的 grant-write ACL 是 workspace-write 授权的持久产物，temp 内
//!   写不拒——临时目录按「临时工作目录」豁免）。
//! - `workspace-write`：受限 token + 仅对 `cwd` 与 OS 临时目录根追加 grant-write
//!   ACL（默认 DACL 已拒写），其余越界写被 OS 拒绝 → `sandbox_denied`。
//! - `danger-full-access`：直接以当前权限 spawn，不做隔离。

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, CONTAINER_INHERIT_ACE, CopySid, CreateRestrictedToken, CreateWellKnownSid,
    EqualSid, GetAce, GetLengthSid, GetTokenInformation, LookupPrivilegeValueW, OBJECT_INHERIT_ACE,
    SetTokenInformation, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
    SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TokenDefaultDacl, TokenGroups,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, OpenProcessToken, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, WaitForSingleObject, TerminateProcess,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_WRITE_ATTRIBUTES,
    FILE_WRITE_DATA, FILE_WRITE_EA, ReadFile, WRITE_DAC, WRITE_OWNER,
};

use crate::{SandboxExecRequest, SandboxExecResult, SandboxMode};

const DISABLE_MAX_PRIVILEGE: u32 = 0x01;
const LUA_TOKEN: u32 = 0x04;
const WRITE_RESTRICTED: u32 = 0x08;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
const WIN_WORLD_SID: i32 = 1;
const GRANT_ACCESS: i32 = 2;
const SE_FILE_OBJECT: i32 = 1;

/// 顶层入口：按模式执行。
pub fn run_sandboxed(request: &SandboxExecRequest) -> Result<SandboxExecResult, String> {
    match request.mode {
        // 全权限：直接以当前权限 spawn（无隔离），仍走同一执行/输出管道。
        SandboxMode::DangerFullAccess => execute_plain(request),
        SandboxMode::ReadOnly | SandboxMode::WorkspaceWrite => execute_isolated(request),
    }
}

/// PowerShell 家族判定（pwsh 方言输出编码前缀仅对 PS 注入；bash/cmd 不适用）。
fn is_powershell_family(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    let name = std::path::Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(lower.as_str());
    matches!(name, "powershell.exe" | "powershell" | "pwsh.exe" | "pwsh")
}

/// UTF-8 管道输出前缀：ava-server 侧（无控制台上下文）spawn 的 PowerShell 5.1
/// 管道输出默认落系统 OEM 代码页（中文系统 CP936/GBK），与 Rust UTF-8 解码假设
/// 冲突——transcript 中 tool_result 中文乱码的根因。脚本前缀强制 UTF-8。
/// 受限 token + 组策略可能把 PS 压入 ConstrainedLanguage（CLM）：.NET 属性 setter
/// 被禁，每次执行都会产生报错噪声（agent 端表现为「间歇性 session 初始化错误」）。
/// 改为 CLM 时跳过 setter（代价：CLM 下中文输出退回 OEM 编码，但不产生报错）。
const UTF8_OUTPUT_PREFIX: &str =
    "if ($ExecutionContext.SessionState.LanguageMode -ne 'ConstrainedLanguage') { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 }; ";

/// 按方言准备脚本文本。
fn effective_script(program: &str, command: &str) -> String {
    if is_powershell_family(program) {
        format!("{UTF8_OUTPUT_PREFIX}{command}")
    } else {
        command.to_string()
    }
}

/// 无隔离执行（danger-full-access）：直接 spawn 方言进程。
fn execute_plain(request: &SandboxExecRequest) -> Result<SandboxExecResult, String> {
    let program = request.program.as_str();
    let script = effective_script(program, &request.command);
    let mut spawn = std::process::Command::new(program);
    if is_powershell_family(program) {
        // profile（conda init 等）会向管道注入噪声并拖慢启动，直通链路同样跳过；
        // `-c` 是 PS `-Command` 的合法缩写，显式用全名避免歧义。
        spawn.arg("-NoProfile").arg("-NonInteractive").arg("-Command");
    } else {
        spawn.arg("-c");
    }
    let output = spawn
        .arg(&script)
        .current_dir(&request.cwd)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("failed to start {program}: {error}"))?;
    Ok(SandboxExecResult::ok(
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

/// 隔离执行（read-only / workspace-write）：受限 token + 路径 ACL + Job Object。
fn execute_isolated(request: &SandboxExecRequest) -> Result<SandboxExecResult, String> {
    // 保留调用方传入的完整路径（如 "C:\Program Files\Git\bin\bash.exe"），
    // 由 CreateProcessW 在 lpCommandLine 中解析；折叠成裸名会落到 WSL 桥。
    let program = request.program.as_str();

    // 1. 受限 token（logon SID 随 token 一并返回，workspace-write ACL 授权用）。
    let (h_token, logon_sid) = unsafe { create_restricted_token()? };

    // 2. 按模式配置可写根：read-only 无写根（默认 DACL 拒写）；workspace-write 授权 cwd。
    match request.mode {
        SandboxMode::ReadOnly => {
            // 默认 DACL 已拒写（restricted token 的 DACL 只含 logon/everyone 只读），
            // 无需额外 ACL；temp 之外的写操作会被 OS 拒绝。OS temp 根的 grant-write
            // ACL 是 workspace-write 授权的持久产物，只读模式下 temp 内写不拒
            // ——临时目录按「临时工作目录」豁免（与既有 scratch 根豁免同因）。
        }
        SandboxMode::WorkspaceWrite => {
            // 授权对象须覆盖全部 restricting SID（logon + Everyone）：WRITE_RESTRICTED
            // token 的 access check 要求每个 restricting SID 都被 GRANT，漏掉
            // Everyone(S-1-1-0) 会导致工作区内写/删仍被拒。
            let psid_logon = logon_sid.as_ptr() as *mut c_void;
            let everyone = unsafe { world_sid()? };
            let psid_everyone = everyone.as_ptr() as *mut c_void;
            unsafe { grant_write_acl(&request.cwd, &[psid_logon, psid_everyone])? };
            // 写根对齐 dsh workspace-write 的「workspace + /tmp」口径：整个 OS 临时
            // 目录就是「临时工作目录」，一次性脚本/探针/中间产物可能落在其任意
            // 子目录（含其它工具创建的、尚不存在的目录）。grant_write_acl 幂等
            // （DACL 已含等价 ACE 则跳过）：SetNamedSecurityInfoW 会把可继承 ACE
            // 传播到全部既有后代，temp 树大（数万条目），不幂等会导致每次执行
            // 都做一次全树重写传播。
            let temp_root = std::env::temp_dir();
            std::fs::create_dir_all(&temp_root)
                .map_err(|error| format!("failed to create temp root {}: {error}", temp_root.display()))?;
            unsafe { grant_write_acl(&temp_root, &[psid_logon, psid_everyone])? };
        }
        SandboxMode::DangerFullAccess => unreachable!("handled in run_sandboxed"),
    }

    // 3. 以受限 token 创建子进程（Job Object 兜底 kill-on-close）。
    // PS 方言先注入 UTF-8 输出前缀（与 execute_plain 同因：受限 token 下无控制台
    // 上下文，PowerShell 5.1 管道默认 GBK，Rust 侧按 UTF-8 解码即乱码）。
    let script = effective_script(program, &request.command);
    let mut proc = unsafe { spawn_isolated(h_token, program, &script, &request.cwd) }?;
    unsafe { CloseHandle(h_token) };

    // 4. 等待退出。
    let outcome = unsafe { wait_for_process(proc.h_process) }?;
    // 5. 读输出。
    let output = unsafe { read_output(proc.h_output_read).unwrap_or_default() };
    // 6. 释放句柄。
    unsafe { cleanup_process(&mut proc) };

    // 归因（结构化信号，上层据此联动审批升级）：
    // - 超时：非权限问题，不标 denied，返回结构化 `timed_out`；
    // - 非零退出：仅当输出含 OS 访问拒绝特征才判 `sandbox_denied`（写越界在
    //   OS 层必产生 Access denied 文案）；普通命令失败（如 exit 1 的 grep 无
    //   匹配）按正常退出码透传，不再误判为沙箱拒绝；
    // - WSL 服务实例化被受限 token 拦截（wsl.exe 输出
    //   `…/Bash/Service/CreateInstance/E_ACCESSDENIED`）：语义唯一，且外层
    //   PowerShell 包装常把进程退出码吃成 0（agent 惯用 `; Write-Host
    //   EXITCODE=$LASTEXITCODE` 收集真实退出码），故不受退出码门槛约束。
    match outcome {
        WaitOutcome::TimedOut => Ok(SandboxExecResult::timed_out(output)),
        WaitOutcome::Exited(exit_code) => {
            let exit_code = exit_code as i32;
            if output_indicates_wsl_denial(&output) {
                let reason = "WSL service instantiation denied in sandbox (restricted token cannot create WSL instance)".to_string();
                return Ok(SandboxExecResult::denied(exit_code, output, reason));
            }
            if exit_code != 0 && output_indicates_access_denied(&output) {
                let reason =
                    format!("OS access denied in sandbox (workspace root: {})", request.cwd.display());
                return Ok(SandboxExecResult::denied(exit_code, output, reason));
            }
            Ok(SandboxExecResult::ok(exit_code, output, String::new()))
        }
    }
}

/// 进程等待结果：正常退出或超时被终止。
enum WaitOutcome {
    Exited(u32),
    TimedOut,
}

/// 输出是否含 OS 访问拒绝特征（denied 归因依据，仅非零退出时调用）。
///
/// 覆盖：Windows Win32（`Access is denied`）、.NET ACL 异常（`Access to the
/// path ... is denied` / `UnauthorizedAccess`）、PowerShell 分类
/// （`PermissionDenied` 归一后无空格不命中，靠 `unauthorizedaccess` 兜住）、
/// POSIX（`Permission denied` / `Operation not permitted`）与中文系统
/// （cmd「拒绝访问」/ .NET「访问被拒绝」）。
fn output_indicates_access_denied(output: &str) -> bool {
    const DENIAL_MARKERS: [&str; 8] = [
        "access is denied",
        "access to the path",
        "permission denied",
        "unauthorizedaccess",
        "operation not permitted",
        "attempted to perform an unauthorized operation",
        "拒绝访问",
        "访问被拒绝",
    ];
    let lower = output.to_lowercase();
    DENIAL_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// 输出是否含 WSL 服务实例化被拒的 HRESULT 特征（沙箱 denied 归因依据）。
///
/// 受限 token 下调用 `wsl.exe`（agent 语境里的 `bash`）会在服务实例化阶段被
/// 拒：`/Bash/Service/CreateInstance/E_ACCESSDENIED`。两个匹配障碍在此归一：
/// - wsl.exe 以 UTF-16LE 输出错误文本，按 UTF-8 解码后 ASCII 字符间夹 `\0`，
///   须先剔除空字节再匹配；
/// - 外层 PowerShell 包装常把退出码吃成 0，该 HRESULT 语义唯一（正常命令
///   失败不会打印它），故由调用方无门槛直判。
fn output_indicates_wsl_denial(output: &str) -> bool {
    output
        .to_lowercase()
        .chars()
        .filter(|c| *c != '\0')
        .collect::<String>()
        .contains("e_accessdenied")
}

/// 受限 token + Job Object 创建子进程，返回进程句柄与输出管道读端。
struct IsolatedProcess {
    h_process: HANDLE,
    h_thread: HANDLE,
    h_job: HANDLE,
    h_output_read: HANDLE,
}

unsafe fn spawn_isolated(
    h_token: HANDLE,
    program: &str,
    command: &str,
    cwd: &Path,
) -> Result<IsolatedProcess, String> {
    // Job Object（kill-on-close 兜底）。
    let mut h_job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if h_job.is_null() {
        return Err(format!("CreateJobObjectW failed: {}", unsafe { GetLastError() }));
    }
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags =
        windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK
            | windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    let ok = unsafe {
        windows_sys::Win32::System::JobObjects::SetInformationJobObject(
            h_job,
            JobObjectExtendedLimitInformation,
            &mut limits as *mut _ as *mut c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        unsafe { CloseHandle(h_job) };
        return Err(format!("SetInformationJobObject failed: {}", unsafe { GetLastError() }));
    }

    // 匿名管道（stdout+stderr 合并；stdin 给空管道）。
    let mut out_read: HANDLE = std::ptr::null_mut();
    let mut out_write: HANDLE = std::ptr::null_mut();
    let mut in_read: HANDLE = std::ptr::null_mut();
    let mut in_write: HANDLE = std::ptr::null_mut();
    let mut sa: windows_sys::Win32::Security::SECURITY_ATTRIBUTES = unsafe { std::mem::zeroed() };
    sa.nLength = std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32;
    sa.bInheritHandle = 1;
    if unsafe { CreatePipe(&mut out_read, &mut out_write, &sa, 0) } == 0 {
        unsafe { CloseHandle(h_job) };
        return Err(format!("CreatePipe(out) failed: {}", unsafe { GetLastError() }));
    }
    if unsafe { CreatePipe(&mut in_read, &mut in_write, &sa, 0) } == 0 {
        unsafe { CloseHandle(out_read) };
        unsafe { CloseHandle(out_write) };
        unsafe { CloseHandle(h_job) };
        return Err(format!("CreatePipe(in) failed: {}", unsafe { GetLastError() }));
    }

    // STARTUPINFOEXW（codex 参照）：lpDesktop 必须显式指向交互桌面——受限 token 下
    // 不设 lpDesktop，PowerShell 等进程会 STATUS_DLL_INIT_FAILED。
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // 默认交互桌面（当前 session 的 WinSta0\Default）。
    let desktop_name = to_wide("Winsta0\\Default");
    si.StartupInfo.lpDesktop = desktop_name.as_ptr() as *mut u16;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdOutput = out_write;
    si.StartupInfo.hStdError = out_write;
    si.StartupInfo.hStdInput = in_read;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // 命令行按 argv 引号规则拼接（codex argv_to_command_line 参照）：
    // program 保留完整路径并加引号，command 作为单参数加引号。
    // cmd.exe 方言用 `/c`（后接原始命令，不引号包裹），bash/pwsh 用 `-c`。
    let exe_name = std::path::Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_string());
    let is_cmd = exe_name.eq_ignore_ascii_case("cmd.exe") || exe_name.eq_ignore_ascii_case("cmd");
    let full_command = if is_cmd {
        // cmd.exe 的 /c 把余下内容当一条命令解析，引号包裹会导致其视为单参数而挂起。
        format!("{} /c {}", quote_windows_arg(program), command)
    } else if is_powershell_family(program) {
        // PS 家族：注入 -NoProfile -NonInteractive，与 execute_plain 同因——profile
        // 噪声与 CLM setter 报错会污染 stderr，干扰沙箱拒绝归因与模型解读。
        argv_to_command_line(&[
            program.to_string(),
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            command.to_string(),
        ])
    } else {
        argv_to_command_line(&[program.to_string(), "-c".to_string(), command.to_string()])
    };
    let command_line = to_wide(&full_command);

    // 显式环境块（codex make_env_block 参照）：继承当前进程环境，排序去重，双 NUL 结尾。
    let env_map: HashMap<String, String> = std::env::vars().collect();
    let env_block = make_env_block(&env_map);

    let cwd_wide = to_wide(cwd.as_os_str());
    let ok = unsafe {
        CreateProcessAsUserW(
            h_token,
            std::ptr::null(),
            command_line.as_ptr() as *mut u16,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            1, // bInheritHandles
            CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            env_block.as_ptr() as *mut c_void,
            cwd_wide.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    unsafe { CloseHandle(out_write) };
    unsafe { CloseHandle(in_read) };
    unsafe { CloseHandle(in_write) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe { CloseHandle(out_read) };
        unsafe { CloseHandle(h_job) };
        return Err(format!("CreateProcessAsUserW failed: {err}"));
    }

    // Job 绑定失败降级为可选（受限 token 已提供隔离）。
    let assigned = unsafe { AssignProcessToJobObject(h_job, pi.hProcess) } != 0;
    if !assigned {
        unsafe { CloseHandle(h_job) };
        h_job = std::ptr::null_mut();
    }

    Ok(IsolatedProcess {
        h_process: pi.hProcess,
        h_thread: pi.hThread,
        h_job,
        h_output_read: out_read,
    })
}

/// 等待进程退出；超时则终止进程（防 pwsh 挂起导致上层 `output().await` 永久阻塞——
/// 已实测：写类命令走沙箱链路时 tool_result 永不返回，UI 卡「思考中」）。
///
/// 超时返回 [`WaitOutcome::TimedOut`]（非权限问题，由调用方归因为 `timed_out`
/// 信号而非 denied）。
unsafe fn wait_for_process(h_process: HANDLE) -> Result<WaitOutcome, String> {
    const WAIT_TIMEOUT_MS: u32 = 30_000;
    let res = unsafe { WaitForSingleObject(h_process, WAIT_TIMEOUT_MS) };
    match res {
        0 => {} // WAIT_OBJECT_0：正常退出
        0x0000_0102 => {
            // WAIT_TIMEOUT：终止进程，返回超时信号。
            unsafe { TerminateProcess(h_process, 1) };
            unsafe { WaitForSingleObject(h_process, 5_000) };
            return Ok(WaitOutcome::TimedOut);
        }
        _ => return Err(format!("WaitForSingleObject failed: {}", unsafe { GetLastError() })),
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(h_process, &mut exit_code) };
    if ok == 0 {
        return Err(format!("GetExitCodeProcess failed: {}", unsafe { GetLastError() }));
    }
    Ok(WaitOutcome::Exited(exit_code))
}

unsafe fn read_output(h_read: HANDLE) -> Result<String, String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut bytes_read: u32 = 0;
    loop {
        let ok = unsafe {
            ReadFile(
                h_read,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut bytes_read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == 109 {
                // ERROR_BROKEN_PIPE：写端关闭，正常结束。
                break;
            }
            return Err(format!("ReadFile failed: {err}"));
        }
        if bytes_read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..bytes_read as usize]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

unsafe fn cleanup_process(proc: &mut IsolatedProcess) {
    if !proc.h_thread.is_null() {
        unsafe { CloseHandle(proc.h_thread) };
    }
    if !proc.h_process.is_null() {
        unsafe { CloseHandle(proc.h_process) };
    }
    if !proc.h_job.is_null() {
        unsafe { CloseHandle(proc.h_job) };
    }
    if !proc.h_output_read.is_null() {
        unsafe { CloseHandle(proc.h_output_read) };
    }
}

/// 创建受限 token（WRITE_RESTRICTED + 禁最高权限 + LUA），默认 DACL 仅授 logon/everyone 只读。
///
/// # Safety
/// 返回的 token 句柄由调用方 `CloseHandle`；logon SID bytes 由调用方持有。
unsafe fn create_restricted_token() -> Result<(HANDLE, Vec<u8>), String> {
    let mut h_base: HANDLE = std::ptr::null_mut();
    let desired = TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ASSIGN_PRIMARY
        | TOKEN_ADJUST_SESSIONID
        | TOKEN_ADJUST_PRIVILEGES
        | TOKEN_ADJUST_DEFAULT;
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), desired, &mut h_base) };
    if ok == 0 {
        return Err(format!("OpenProcessToken failed: {}", unsafe { GetLastError() }));
    }

    // 读取 logon SID + world SID 作为 restricting SID。
    let mut logon_sid = unsafe { get_logon_sid_bytes(h_base) }?;
    let psid_logon = logon_sid.as_mut_ptr() as *mut c_void;
    let mut everyone = unsafe { world_sid() }?;
    let psid_everyone = everyone.as_mut_ptr() as *mut c_void;

    let mut entries: Vec<SID_AND_ATTRIBUTES> = vec![unsafe { std::mem::zeroed() }; 2];
    entries[0].Sid = psid_logon;
    entries[0].Attributes = 0;
    entries[1].Sid = psid_everyone;
    entries[1].Attributes = 0;

    let mut new_token: HANDLE = std::ptr::null_mut();
    let flags = DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED;
    let ok = unsafe {
        CreateRestrictedToken(
            h_base,
            flags,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            entries.len() as u32,
            entries.as_mut_ptr(),
            &mut new_token,
        )
    };
    unsafe { CloseHandle(h_base) };
    if ok == 0 {
        return Err(format!("CreateRestrictedToken failed: {}", unsafe { GetLastError() }));
    }

    // 默认 DACL：logon + everyone 只读（GRANT 读/执行，不含写）。
    unsafe { set_default_readonly_dacl(new_token, &[psid_logon, psid_everyone]) }?;
    // 保留 SeChangeNotifyPrivilege（目录遍历需要）。
    unsafe { enable_privilege(new_token, "SeChangeNotifyPrivilege") }?;
    Ok((new_token, logon_sid))
}

/// 读取 token 的 logon SID（restricting SID 用）。
///
/// # Safety
/// `h_token` 必须是合法 token 句柄。
unsafe fn get_logon_sid_bytes(h_token: HANDLE) -> Result<Vec<u8>, String> {
    let mut needed: u32 = 0;
    unsafe { GetTokenInformation(h_token, TokenGroups, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err("GetTokenInformation(TokenGroups) size probe failed".to_string());
    }
    let mut buffer = vec![0u8; needed as usize];
    if unsafe { GetTokenInformation(h_token, TokenGroups, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0
    {
        return Err(format!("GetTokenInformation(TokenGroups) failed: {}", unsafe { GetLastError() }));
    }
    let offset = std::mem::offset_of!(TOKEN_GROUPS, Groups);
    let stride = std::mem::size_of::<SID_AND_ATTRIBUTES>();
    let count = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<u32>()) } as usize;
    for index in 0..count {
        let entry =
            unsafe { std::ptr::read_unaligned(buffer.as_ptr().add(offset + index * stride).cast::<SID_AND_ATTRIBUTES>()) };
        if entry.Attributes & SE_GROUP_LOGON_ID == SE_GROUP_LOGON_ID {
            // 复制 SID 字节。
            return copy_sid_bytes(entry.Sid);
        }
    }
    Err("logon SID not found in token".to_string())
}

unsafe fn copy_sid_bytes(psid: *mut c_void) -> Result<Vec<u8>, String> {
    let len = unsafe { GetLengthSid(psid) };
    if len == 0 {
        return Err("GetLengthSid returned 0".to_string());
    }
    let mut buf = vec![0u8; len as usize];
    let ok = unsafe { CopySid(len, buf.as_mut_ptr().cast(), psid) };
    if ok == 0 {
        return Err("CopySid failed".to_string());
    }
    Ok(buf)
}

/// World SID（S-1-1-0）。
///
/// # Safety
/// 内部仅调用 `CreateWellKnownSid`。
unsafe fn world_sid() -> Result<Vec<u8>, String> {
    let mut size: u32 = 0;
    unsafe { CreateWellKnownSid(WIN_WORLD_SID, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) };
    let mut buf = vec![0u8; size as usize];
    let ok = unsafe { CreateWellKnownSid(WIN_WORLD_SID, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) };
    if ok == 0 {
        return Err(format!("CreateWellKnownSid failed: {}", unsafe { GetLastError() }));
    }
    Ok(buf)
}

/// 设置默认 DACL：logon SID 授 GENERIC_ALL，OWNER RIGHTS (S-1-3-4) 仅授 READ_CONTROL
/// （codex set_default_dacl 参照）。
///
/// 注意：此前只授 logon/everyone `FILE_GENERIC_READ | FILE_EXECUTE`，导致子进程
/// 创建内核对象（如 msys 信号管道）ACCESS_DENIED。对齐 codex：logon SID 全权 +
/// OWNER RIGHTS 抑制隐式 WRITE_DAC。
///
/// # Safety
/// `h_token` 必须是合法 token 句柄；`psids` 是裸 SID 指针数组。
unsafe fn set_default_readonly_dacl(h_token: HANDLE, psids: &[*mut c_void]) -> Result<(), String> {
    const GENERIC_ALL: u32 = 0x1000_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    let owner_rights = unsafe { local_sid("S-1-3-4")? };

    let entries: Vec<EXPLICIT_ACCESS_W> = psids
        .iter()
        .map(|psid| EXPLICIT_ACCESS_W {
            grfAccessPermissions: GENERIC_ALL,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: 0,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: 0,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: *psid as *mut u16,
            },
        })
        .chain(std::iter::once(EXPLICIT_ACCESS_W {
            grfAccessPermissions: READ_CONTROL,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: 0,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: 0,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: owner_rights.as_ptr() as *mut u16,
            },
        }))
        .collect();
    let mut p_new_dacl: *mut ACL = std::ptr::null_mut();
    let res = unsafe { SetEntriesInAclW(entries.len() as u32, entries.as_ptr(), std::ptr::null_mut(), &mut p_new_dacl) };
    if res != windows_sys::Win32::Foundation::ERROR_SUCCESS {
        return Err(format!("SetEntriesInAclW failed: {res}"));
    }
    #[repr(C)]
    struct TokenDefaultDaclInfo {
        default_dacl: *mut ACL,
    }
    let mut info = TokenDefaultDaclInfo {
        default_dacl: p_new_dacl,
    };
    let ok = unsafe {
        SetTokenInformation(
            h_token,
            TokenDefaultDacl,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<TokenDefaultDaclInfo>() as u32,
        )
    };
    unsafe { local_free(p_new_dacl as *mut c_void) };
    if ok == 0 {
        return Err(format!("SetTokenInformation(TokenDefaultDacl) failed: {}", unsafe { GetLastError() }));
    }
    Ok(())
}

/// 解析字符串 SID 为裸 SID 字节（用 `ConvertStringSidToSidW`）。
unsafe fn local_sid(sid_str: &str) -> Result<Vec<u8>, String> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSidToSidW(StringSid: *const u16, Sid: *mut *mut c_void) -> i32;
    }
    let w = to_wide(sid_str);
    let mut psid: *mut c_void = std::ptr::null_mut();
    let ok = unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut psid) };
    if ok == 0 {
        return Err(format!("ConvertStringSidToSidW failed for {sid_str}: {}", unsafe { GetLastError() }));
    }
    let len = unsafe { GetLengthSid(psid) };
    if len == 0 {
        unsafe { local_free(psid) };
        return Err(format!("GetLengthSid failed for {sid_str}"));
    }
    let mut out = vec![0u8; len as usize];
    let ok = unsafe { CopySid(len, out.as_mut_ptr().cast(), psid) };
    unsafe { local_free(psid) };
    if ok == 0 {
        return Err(format!("CopySid failed for {sid_str}"));
    }
    Ok(out)
}

/// 启用单个 token privilege。
///
/// # Safety
/// `h_token` 必须是合法 token 句柄。
unsafe fn enable_privilege(h_token: HANDLE, name: &str) -> Result<(), String> {
    let mut luid = windows_sys::Win32::Foundation::LUID { LowPart: 0, HighPart: 0 };
    let ok = unsafe { LookupPrivilegeValueW(std::ptr::null(), to_wide(name).as_ptr(), &mut luid) };
    if ok == 0 {
        return Err(format!("LookupPrivilegeValueW failed: {}", unsafe { GetLastError() }));
    }
    let mut tp: TOKEN_PRIVILEGES = unsafe { std::mem::zeroed() };
    tp.PrivilegeCount = 1;
    tp.Privileges[0].Luid = luid;
    tp.Privileges[0].Attributes = 0x0000_0002; // SE_PRIVILEGE_ENABLED
    let ok2 = unsafe { AdjustTokenPrivileges(h_token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok2 == 0 {
        return Err(format!("AdjustTokenPrivileges failed: {}", unsafe { GetLastError() }));
    }
    let err = unsafe { GetLastError() };
    if err != 0 {
        return Err(format!("AdjustTokenPrivileges error {err}"));
    }
    Ok(())
}

/// 对 `path` 追加 grant-write ACE（workspace-write 可写根授权），仅补 DACL 中
/// 尚未含等价 ACE 的 trustee（幂等）。
///
/// 授权对象必须是 restricted token 的 **restricting SID 全集**（logon SID +
/// Everyone S-1-1-0，而非账号名 SID）：access check 要求每个 restricting SID
/// 对目标路径同时 GRANT write，账号名 SID 不在 restricting 列表里，授权它无效。
///
/// 幂等的必要性：workspace-write 每次执行都会对写根调用本函数，而
/// SetNamedSecurityInfoW 会把可继承 ACE 传播到全部既有后代——OS temp 树大
/// （数万条目），DACL 已含等价 ACE 时必须跳过，否则每次执行都全树重写传播。
///
/// # Safety
/// `psids` 必须指向合法 SID。
unsafe fn grant_write_acl(path: &Path, psids: &[*mut c_void]) -> Result<(), String> {
    let write_mask =
        FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA | FILE_APPEND_DATA | DELETE | WRITE_DAC | WRITE_OWNER;
    let mut missing: Vec<*mut c_void> = Vec::new();
    for &psid in psids {
        if !unsafe { dacl_grants_write(path, write_mask, psid)? } {
            missing.push(psid);
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    for psid in missing {
        unsafe { add_ace(path, write_mask, psid)? };
    }
    Ok(())
}

/// DACL 是否已含对 `psid` 覆盖 `mask` 的 allow ACE（且带目录/文件继承标志）。
///
/// # Safety
/// `psid` 必须指向合法 SID。
unsafe fn dacl_grants_write(path: &Path, mask: u32, psid: *mut c_void) -> Result<bool, String> {
    let wpath = to_wide(path);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sd: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut p_dacl,
            std::ptr::null_mut(),
            &mut p_sd,
        )
    };
    if code != windows_sys::Win32::Foundation::ERROR_SUCCESS {
        return Err(format!("GetNamedSecurityInfoW failed for {}: {code}", path.display()));
    }
    let mut granted = false;
    // GetAce 索引越界返回 0，逐项迭代到失败即可，无需再查 ACL_SIZE_INFORMATION。
    let mut index: u32 = 0;
    loop {
        let mut p_ace: *mut c_void = std::ptr::null_mut();
        if unsafe { GetAce(p_dacl, index, &mut p_ace) } == 0 {
            break;
        }
        index += 1;
        let header = unsafe { &*(p_ace as *const ACE_HEADER) };
        // 0 = ACCESS_ALLOWED_ACE_TYPE（windows-sys 0.59 未导出该常量）。
        if header.AceType != 0 {
            continue;
        }
        let ace = unsafe { &*(p_ace as *const ACCESS_ALLOWED_ACE) };
        let inherit_flags = (CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE) as u8;
        let inherits = ace.Header.AceFlags & inherit_flags == inherit_flags;
        let psid_ace = &ace.SidStart as *const _ as *mut c_void;
        let matches = ace.Mask & mask == mask && inherits && unsafe { EqualSid(psid_ace, psid) } != 0;
        if matches {
            granted = true;
            break;
        }
    }
    unsafe { local_free(p_sd) };
    Ok(granted)
}

unsafe fn add_ace(path: &Path, mask: u32, psid_trustee: *mut c_void) -> Result<(), String> {
    let wpath = to_wide(path);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sd: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut p_dacl,
            std::ptr::null_mut(),
            &mut p_sd,
        )
    };
    if code != windows_sys::Win32::Foundation::ERROR_SUCCESS {
        return Err(format!("GetNamedSecurityInfoW failed for {}: {code}", path.display()));
    }

    // 授权对象用 restricting SID（ACE 才能命中 access check）；继承标志使 ACE
    // 传播到子目录/子文件（SetNamedSecurityInfoW 会同步传播到已存在的后代），
    // 否则工作区内既有子目录/文件的写/删仍被拒。
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: psid_trustee as *mut u16,
        },
    };
    let mut p_new_dacl: *mut ACL = std::ptr::null_mut();
    let code = unsafe { SetEntriesInAclW(1, &entry, p_dacl, &mut p_new_dacl) };
    if code != windows_sys::Win32::Foundation::ERROR_SUCCESS {
        unsafe { local_free(p_sd) };
        return Err(format!("SetEntriesInAclW failed: {code}"));
    }
    let code = unsafe {
        SetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            p_new_dacl,
            std::ptr::null_mut(),
        )
    };
    unsafe { local_free(p_new_dacl as *mut c_void) };
    unsafe { local_free(p_sd) };
    if code != windows_sys::Win32::Foundation::ERROR_SUCCESS {
        return Err(format!("SetNamedSecurityInfoW failed for {}: {code}", path.display()));
    }
    Ok(())
}

unsafe fn local_free(p: *mut c_void) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(hMem: *mut c_void) -> *mut c_void;
    }
    unsafe { LocalFree(p) };
}

/// 字符串/路径 → UTF-16 宽字符缓冲（NUL 结尾）。
fn to_wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    let mut wide: Vec<u16> = value.as_ref().encode_wide().collect();
    wide.push(0);
    wide
}

/// 按 Windows CommandLineToArgvW/CRT 规则引号包裹单个参数。
fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes =
        arg.is_empty() || arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
            }
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                if backslashes > 0 {
                    quoted.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                }
                quoted.push(ch);
            }
        }
    }
    if backslashes > 0 {
        quoted.push_str(&"\\".repeat(backslashes * 2));
    }
    quoted.push('"');
    quoted
}

/// argv 数组 → CreateProcess 命令行（逐参数引号后空格连接）。
fn argv_to_command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| quote_windows_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 显式环境块：排序去重 → `KEY=VALUE\0` 序列 → 双 NUL 结尾（codex make_env_block 参照）。
fn make_env_block(env: &HashMap<String, String>) -> Vec<u16> {
    let mut items: Vec<(&str, &str)> =
        env.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
    items.sort_by(|a, b| a.0.to_uppercase().cmp(&b.0.to_uppercase()).then(a.0.cmp(b.0)));
    items.dedup_by(|a, b| a.0.eq_ignore_ascii_case(b.0));
    let mut block: Vec<u16> = Vec::new();
    for (key, value) in items {
        let mut entry = to_wide(format!("{key}={value}"));
        entry.pop(); // 去掉单个 NUL，改由下方统一 push。
        block.extend_from_slice(&entry);
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
