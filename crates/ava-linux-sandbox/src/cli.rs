//! 边车 CLI 契约。

use clap::Parser;
use std::path::PathBuf;

/// Linux 沙箱 CLI：解析策略与待执行命令。
#[derive(Debug, Parser)]
#[command(name = "ava-linux-sandbox")]
pub struct LinuxSandboxCommand {
    /// 沙箱策略解析基准目录（可写根相对路径的基准）。
    #[arg(long)]
    pub sandbox_policy_cwd: PathBuf,

    /// 实际执行命令的工作目录。
    #[arg(long)]
    pub command_cwd: PathBuf,

    /// 权限档 JSON（`{"writable_roots":[...],"read_only_roots":[...],"network":...}`）。
    #[arg(long)]
    pub permission_profile: String,

    /// 使用 legacy Landlock 路径（不用 bwrap）。
    #[arg(long, default_value_t = false)]
    pub use_legacy_landlock: bool,

    /// 禁用 `/proc` 挂载（`--no-proc`）。
    #[arg(long, default_value_t = false)]
    pub no_proc: bool,

    /// 待执行命令（trailing var arg）。
    pub command: Vec<String>,
}

/// 解析权限档 JSON。
pub fn parse_permission_profile(
    raw: &str,
) -> std::result::Result<crate::policy::PermissionProfile, String> {
    serde_json::from_str(raw).map_err(|err| format!("invalid permission profile: {err}"))
}
