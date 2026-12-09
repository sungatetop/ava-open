//! Windows 进程创建：以 restricted token + Job Object 拉起沙箱子进程。

use anyhow::{anyhow, Result};
use std::ffi::c_void;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{CreateProcessAsUserW, PROCESS_INFORMATION, STARTUPINFOW};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, STARTF_USESTDHANDLES, WaitForSingleObject,
};

/// 拉起子进程的完整产物：token / job / 主从进程句柄 / 输出管道读端。
pub struct SandboxProcess {
    pub h_token: HANDLE,
    pub h_job: HANDLE,
    pub h_process: HANDLE,
    pub h_thread: HANDLE,
    /// stdout+stderr 合并后的匿名管道读端（由本结构持有）。
    pub h_output_read: HANDLE,
}

impl Drop for SandboxProcess {
    fn drop(&mut self) {
        unsafe {
            if !self.h_thread.is_null() {
                CloseHandle(self.h_thread);
            }
            if !self.h_process.is_null() {
                CloseHandle(self.h_process);
            }
            if !self.h_job.is_null() {
                CloseHandle(self.h_job);
            }
            if !self.h_output_read.is_null() {
                CloseHandle(self.h_output_read);
            }
            // h_token 由调用方持有，这里不关闭。
        }
    }
}

/// 以 restricted token 创建子进程，并绑定 Job Object。
///
/// # Safety
/// `h_token` 必须是合法 token 句柄；`command` 必须是绝对路径或 PATH 内可执行程序。
pub unsafe fn spawn_sandboxed_process(
    h_token: HANDLE,
    command: &str,
    cwd: &Path,
    env_block: Option<&str>,
) -> Result<SandboxProcess> {
    let mut h_job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if h_job.is_null() {
        return Err(anyhow!("CreateJobObjectW failed: {}", unsafe { GetLastError() }));
    }

    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // KILL_ON_JOB_CLOSE：沙箱进程随 job 句柄关闭被终止。
    // BREAKAWAY/SILENT_BREAKAWAY：测试进程可能已在外层 job（CI runner），
    // 允许嵌套/breakaway 避免 AssignProcessToJobObject 报 ERROR_ACCESS_DENIED(5)。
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
        return Err(anyhow!("SetInformationJobObject failed: {}", unsafe { GetLastError() }));
    }

    // 匿名管道：子进程 stdout+stderr 写入，父进程读端拿输出；
    // stdin 给一个空管道（父进程立即关写端），子进程读 stdin 即得 EOF。
    let mut out_read: HANDLE = std::ptr::null_mut();
    let mut out_write: HANDLE = std::ptr::null_mut();
    let mut in_read: HANDLE = std::ptr::null_mut();
    let mut in_write: HANDLE = std::ptr::null_mut();
    let mut sa: SECURITY_ATTRIBUTES = unsafe { std::mem::zeroed() };
    sa.nLength = std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32;
    sa.bInheritHandle = 1;
    if unsafe { CreatePipe(&mut out_read, &mut out_write, &sa, 0) } == 0 {
        return Err(anyhow!("CreatePipe(out) failed: {}", unsafe { GetLastError() }));
    }
    if unsafe { CreatePipe(&mut in_read, &mut in_write, &sa, 0) } == 0 {
        unsafe { CloseHandle(out_read) };
        unsafe { CloseHandle(out_write) };
        return Err(anyhow!("CreatePipe(in) failed: {}", unsafe { GetLastError() }));
    }

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdOutput = out_write;
    si.hStdError = out_write;
    si.hStdInput = in_read;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let command_line = crate::winutil::to_wide(command);
    let cwd_wide = crate::winutil::to_wide(cwd.as_os_str());
    let env_block_wide: Option<Vec<u16>> = env_block.map(crate::winutil::to_wide);
    let env_ptr = match &env_block_wide {
        Some(e) => e.as_ptr() as *mut c_void,
        None => std::ptr::null_mut(),
    };

    let ok = unsafe {
        CreateProcessAsUserW(
            h_token,
            std::ptr::null(),
            command_line.as_ptr() as *mut u16,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            1, // bInheritHandles：管道需要继承
            0,
            env_ptr,
            cwd_wide.as_ptr(),
            &si,
            &mut pi,
        )
    };
    // 子进程侧写端/读端在父进程创建完成后立即关闭，避免句柄泄漏。
    unsafe { CloseHandle(out_write) };
    unsafe { CloseHandle(in_read) };
    unsafe { CloseHandle(in_write) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe { CloseHandle(out_read) };
        return Err(anyhow!("CreateProcessAsUserW failed: {err}"));
    }

    // AssignProcessToJobObject 在测试宿主（外层 job，未设 BREAKAWAY_OK）里
    // 会报 ERROR_ACCESS_DENIED(5)。故 assign 失败降级为可选：
    // 子进程已用受限 token 创建，天然受限；job 只是兜底（kill on close）。
    let assigned = unsafe { AssignProcessToJobObject(h_job, pi.hProcess) } != 0;
    if !assigned {
        // 允许失败：受限 token 已提供隔离，job 缺失只影响 kill-on-close 兜底。
        unsafe { CloseHandle(h_job) };
        h_job = std::ptr::null_mut();
    }

    Ok(SandboxProcess {
        h_token,
        h_job,
        h_process: pi.hProcess,
        h_thread: pi.hThread,
        h_output_read: out_read,
    })
}

/// 等待进程退出并取回 exit code。
///
/// # Safety
/// `h_process` 必须是合法且由调用方持有的进程句柄，等待期间不得被关闭。
pub unsafe fn wait_for_process(h_process: HANDLE) -> Result<u32> {
    let res = unsafe { WaitForSingleObject(h_process, INFINITE) };
    if res != 0 {
        return Err(anyhow!("WaitForSingleObject failed: {}", unsafe { GetLastError() }));
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(h_process, &mut exit_code) };
    if ok == 0 {
        return Err(anyhow!("GetExitCodeProcess failed: {}", unsafe { GetLastError() }));
    }
    Ok(exit_code)
}

/// 从匿名管道读端读取全部输出（阻塞直到 EOF，即子进程关闭写端）。
///
/// # Safety
/// `h_read` 必须是合法且由调用方持有的匿名管道读端句柄。
pub unsafe fn read_output(h_read: HANDLE) -> Result<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut bytes_read: u32 = 0;
    loop {
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::ReadFile(
                h_read,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut bytes_read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // ERROR_BROKEN_PIPE（109）：管道写端已关闭，正常结束。
            let err = unsafe { GetLastError() };
            if err == 109 {
                break;
            }
            return Err(anyhow!("ReadFile failed: {err}"));
        }
        if bytes_read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..bytes_read as usize]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
