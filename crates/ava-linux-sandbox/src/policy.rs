//! 权限档类型与主进程侧编排：解析 CLI → 合成权限档 → 构建 bwrap → fork/exec。

use crate::cli::LinuxSandboxCommand;
use std::path::PathBuf;

/// 文件系统沙箱策略（边车子集）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSystemSandboxPolicy {
    /// 平台默认只读根（bin/sbin/usr/etc 等）。
    pub read_only_roots: Vec<PathBuf>,
    /// 可写根（workspace primary + roots）。
    pub writable_roots: Vec<PathBuf>,
    /// 拒读路径（如 secrets、凭证文件）。
    pub deny_read_paths: Vec<PathBuf>,
    /// 拒写路径（保护子路径，如 `.git`、`.ava`）。
    pub deny_write_paths: Vec<PathBuf>,
}

/// 网络沙箱策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkSandboxPolicy {
    /// 禁网（`--unshare-net`）。
    #[default]
    Isolated,
    /// 全开。
    FullAccess,
}

/// 权限档：文件系统 + 网络策略组合。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionProfile {
    pub file_system: FileSystemSandboxPolicy,
    pub network: NetworkSandboxPolicy,
}

/// 主进程侧编排入口。
pub fn run(cmd: LinuxSandboxCommand) -> std::result::Result<(), String> {
    let profile = crate::cli::parse_permission_profile(&cmd.permission_profile)?;
    let network_mode = match profile.network {
        NetworkSandboxPolicy::Isolated => crate::bwrap::BwrapNetworkMode::Isolated,
        NetworkSandboxPolicy::FullAccess => crate::bwrap::BwrapNetworkMode::FullAccess,
    };
    let options = crate::bwrap::BwrapOptions {
        mount_proc: !cmd.no_proc,
        network_mode,
    };
    let bwrap_args = crate::bwrap::create_bwrap_command_args(&cmd.command, &profile, options);
    // Landlock 安装在当前线程（bwrap 之后，作为纵深防御）。
    crate::landlock::apply_permission_profile_to_current_thread(&profile)?;
    // fork/exec。
    let mut child = std::process::Command::new(&bwrap_args[0])
        .args(&bwrap_args[1..])
        .current_dir(&cmd.command_cwd)
        .spawn()
        .map_err(|e| format!("failed to spawn bwrap: {e}"))?;
    let status = child
        .wait()
        .map_err(|e| format!("failed to wait bwrap: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("bwrap exited with {status}"))
    }
}
