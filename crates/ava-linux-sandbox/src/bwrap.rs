//! Bubblewrap 参数构建。

use std::path::Path;

/// Linux 平台默认只读根。
pub const LINUX_PLATFORM_DEFAULT_READ_ROOTS: [&str; 8] = [
    "/bin", "/sbin", "/usr", "/etc", "/lib", "/lib64", "/nix/store", "/run/current-system/sw",
];

/// bwrap 网络模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BwrapNetworkMode {
    /// 网络完全隔离（`--unshare-net`）。
    Isolated,
    /// 代理白名单（仍 unshare-net，代理经宿主侧转发）。
    ProxyOnly,
    /// 网络全开。
    FullAccess,
}

impl BwrapNetworkMode {
    /// 是否 unshare 网络命名空间。
    pub fn should_unshare_network(self) -> bool {
        !matches!(self, Self::FullAccess)
    }
}

/// bwrap 可选参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BwrapOptions {
    /// 是否挂载 `/proc`（`--no-proc` 时为 false）。
    pub mount_proc: bool,
    /// 网络模式。
    pub network_mode: BwrapNetworkMode,
}

/// 生成 bwrap 命令参数。
///
/// 布局：默认 `--tmpfs /` 只读根 + `--ro-bind` 可读根 + `--bind` 可写根 + 保护
/// 子路径以 `--ro-bind` 重放覆盖（bwrap 后声明优先级高）。
pub fn create_bwrap_command_args(
    command: &[String],
    profile: &crate::policy::PermissionProfile,
    options: BwrapOptions,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "bwrap".into(),
        "--new-session".into(),
        "--die-with-parent".into(),
        "--unshare-user".into(),
        "--unshare-pid".into(),
        "--unshare-ipc".into(),
        "--dev".into(),
        "/dev".into(),
    ];
    if options.network_mode.should_unshare_network() {
        args.push("--unshare-net".into());
    }
    if !options.mount_proc {
        args.push("--no-proc".into());
    }
    // 默认只读根 + 自定义只读根。
    for root in LINUX_PLATFORM_DEFAULT_READ_ROOTS {
        let p = Path::new(root);
        if p.exists() {
            args.push("--ro-bind".into());
            args.push(root.into());
            args.push(root.into());
        }
    }
    for root in &profile.file_system.read_only_roots {
        if root.exists() {
            args.push("--ro-bind".into());
            args.push(root.to_string_lossy().into_owned());
            args.push(root.to_string_lossy().into_owned());
        }
    }
    // 临时根：`/tmp` 以 tmpfs 挂载（000 权限，仅 root 可写，然后 remount-ro）。
    args.push("--tmpfs".into());
    args.push("/tmp".into());
    args.push("--perms".into());
    args.push("000".into());
    // 可写根：workspace primary + roots。
    for root in &profile.file_system.writable_roots {
        if root.exists() {
            args.push("--bind".into());
            args.push(root.to_string_lossy().into_owned());
            args.push(root.to_string_lossy().into_owned());
        }
    }
    // 拒读路径：`--perms 000 --tmpfs <path>` 遮罩。
    for path in &profile.file_system.deny_read_paths {
        if path.exists() {
            args.push("--perms".into());
            args.push("000".into());
            args.push("--tmpfs".into());
            args.push(path.to_string_lossy().into_owned());
        }
    }
    // 拒写路径（保护子路径）：`--ro-bind` 重放覆盖（后声明优先级高）。
    for path in &profile.file_system.deny_write_paths {
        if path.exists() {
            args.push("--ro-bind".into());
            args.push(path.to_string_lossy().into_owned());
            args.push(path.to_string_lossy().into_owned());
        }
    }
    // 切换到命令 cwd（相对路径以此为准）。
    args.push("--chdir".into());
    args.push(
        profile
            .file_system
            .writable_roots
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into()),
    );
    args.extend(command.iter().cloned());
    args
}

#[cfg(test)]
#[path = "bwrap_tests.rs"]
mod tests;
