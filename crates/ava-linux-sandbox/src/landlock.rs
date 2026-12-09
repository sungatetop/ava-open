//! Landlock 文件系统规则安装。
//!
//! 仅 `cfg(target_os = "linux")` 编译；非 Linux 平台此模块为空实现。

use crate::policy::PermissionProfile;

/// Linux 沙箱边车 arg0 固定名。
pub const AVA_LINUX_SANDBOX_ARG0: &str = "ava-linux-sandbox";

/// 把权限档安装到当前线程的 Landlock ruleset。
///
/// - `PR_SET_NO_NEW_PRIVS`：保证不被 setuid 提升；
/// - `writable_roots` 逐个 `add_path_beneath_rules(RW)`；
/// - 拒写路径在 bwrap 后声明优先级高（`--ro-bind` 重放覆盖）。
pub fn apply_permission_profile_to_current_thread(
    profile: &PermissionProfile,
) -> std::result::Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use landlock::{
            Access, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, ABI,
        };
        let abi = ABI::V1;
        let access_ro = AccessFs::from_bits(abi, landlock::AccessFs::ReadFile.bits())
            .ok_or("landlock: read-file access not supported")?;
        let access_rw = AccessFs::from_bits(abi, landlock::AccessFs::ReadFile.bits())
            .zip(AccessFs::from_bits(abi, landlock::AccessFs::WriteFile.bits()))
            .ok_or("landlock: rw access not supported")?;
        let mut ruleset = Ruleset::default()
            .set_compatibility(abi)
            .create()
            .map_err(|e| format!("landlock create ruleset: {e}"))?;
        ruleset = ruleset
            .set_no_new_privs(true)
            .map_err(|e| format!("landlock set no new privs: {e}"))?;
        // 只读根。
        for root in &profile.file_system.read_only_roots {
            ruleset = ruleset
                .add_path_beneath_rules(access_ro, root)
                .map_err(|e| format!("landlock add ro rules: {e}"))?;
        }
        // 可写根。
        for root in &profile.file_system.writable_roots {
            ruleset = ruleset
                .add_path_beneath_rules(access_rw, root)
                .map_err(|e| format!("landlock add rw rules: {e}"))?;
        }
        let status = ruleset
            .restrict_self()
            .map_err(|e| format!("landlock restrict self: {e}"))?;
        match status.ruleset {
            RulesetStatus::FullyEnforced => Ok(()),
            _ => Err("landlock ruleset not fully enforced".into()),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = profile;
        Err("landlock is only supported on Linux".into())
    }
}
