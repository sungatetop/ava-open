//! 控制台事件守护：避免 ava-server 被外部控制台中断事件静默打死。
//!
//! 背景：Windows 的 `CTRL_C_EVENT` **无法限定到某个进程组**，会广播给共享同一
//! 控制台的所有进程。ava-server 由 Tauri 壳以 `CREATE_NO_WINDOW` 拉起，拥有一个
//! 隐藏控制台；后台任务（`ava-toolkit::background`）继承该控制台。若某个脚本执行
//! `os.kill(pid, signal.CTRL_C_EVENT)`，事件会连带打到 ava-server 上。
//!
//! 未注册处理器时走系统默认处理器 = 立即终止进程，日志里既无 graceful shutdown
//! 也无 panic，表现为「边车凭空消失」。本模块注册处理器，把中断事件降级为一条
//! WARN 日志并忽略，使这类误伤可被排查。
//!
//! 注意：注册后 Ctrl+C 不再终止本进程。需要停止边车时走
//! `POST /v1/browser/shutdown`（Tauri 壳的 `Sidecar::stop` 即此路径）或
//! `taskkill /F`（`TerminateProcess` 不受控制台处理器影响）。

/// 安装控制台事件处理器（仅 Windows 有控制台事件语义，其他平台为空操作）。
pub fn install() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

        // SAFETY: 处理器为 `extern "system"` 静态函数，无捕获、无生命周期依赖；
        // 注册后由系统在控制台事件线程上调用，进程存活期间始终有效。
        let ok = unsafe { SetConsoleCtrlHandler(Some(handle_ctrl_event), 1) };
        if ok == 0 {
            tracing::warn!("控制台事件处理器注册失败，中断事件将走系统默认处理（直接终止）");
        }
    }
}

/// 控制台事件回调：中断类事件记录后忽略，其余交回系统默认处理。
#[cfg(windows)]
unsafe extern "system" fn handle_ctrl_event(ctrl_type: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};

    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => {
            tracing::warn!(
                ctrl_type,
                "收到控制台中断事件，已忽略（避免被外部脚本的 CTRL_C_EVENT 误杀；停止边车请走 /v1/browser/shutdown）"
            );
            1 // TRUE：已处理，阻止系统默认的终止行为
        }
        _ => 0, // FALSE：交回系统默认处理（关闭/注销/关机等）
    }
}
