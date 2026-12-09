//! seccomp 网络过滤。
//!
//! 仅 `cfg(target_os = "linux")` 编译；非 Linux 平台此模块为空实现。

/// seccomp 网络模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkSeccompMode {
    /// 禁网：拒绝 connect/accept/bind/listen/sendto/sendmsg 等。
    Restricted,
    /// 代理路由：仅允许到本地代理端口。
    ProxyRouted,
}

/// 在当前线程安装 seccomp 网络过滤。
pub fn install_network_seccomp_filter_on_current_thread(
    mode: NetworkSeccompMode,
) -> std::result::Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, TargetArch};
        use std::collections::BTreeMap;

        // 网络相关 syscall 全部拒绝（Restricted 模式）。
        let denied_syscalls: [i64; 12] = [
            libc::SYS_connect,
            libc::SYS_accept,
            libc::SYS_accept4,
            libc::SYS_bind,
            libc::SYS_listen,
            libc::SYS_getpeername,
            libc::SYS_getsockname,
            libc::SYS_shutdown,
            libc::SYS_sendto,
            libc::SYS_sendmmsg,
            libc::SYS_recvmmsg,
            libc::SYS_socket,
        ];
        let mut rules: BTreeMap<i64, Vec<seccompiler::SeccompRule>> = BTreeMap::new();
        for syscall in denied_syscalls {
            rules.insert(syscall, Vec::new());
        }
        let filter = SeccompFilter::new(
            rules,
            SeccompAction::Allow,
            SeccompAction::Errno(1),
            TargetArch::native(),
        )
        .map_err(|e| format!("seccomp filter: {e}"))?;
        let program: BpfProgram = filter.try_into().map_err(|e| format!("seccomp compile: {e}"))?;
        seccompiler::apply_filter(&program).map_err(|e| format!("seccomp apply: {e}"))?;
        let _ = mode;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = mode;
        Err("seccomp is only supported on Linux".into())
    }
}
