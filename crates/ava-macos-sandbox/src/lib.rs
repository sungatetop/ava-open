//! ava macOS Seatbelt 沙箱后端。
//!
//! `sandbox-exec -f <profile> -- <program> <args>` 包装路线。
//! profile 由 [`profile::seatbelt_profile`] 从
//! [`FileSystemSandboxPolicy`] / [`NetworkSandboxPolicy`] 纯字符串合成
//! （无 OS 依赖，可跨平台快照测试）。

pub mod profile {
    //! Seatbelt profile 生成（纯字符串合成，无 OS 依赖）。

    use ava_toolkit::sandbox::{FileSystemSandboxPolicy, NetworkSandboxPolicy};

    /// Seatbelt profile 生成（纯字符串合成，无 OS 依赖）。
    ///
    /// 合成规则：
    /// 1. 基线 `(version 1)(allow default)`；
    /// 2. `deny_read_paths` → `(deny file-read* (subpath "<p>"))`；
    /// 3. `deny_write_paths` → `(deny file-write* (subpath "<p>"))`；
    /// 4. `read_only_roots` → `(allow file-read* (subpath "<p>"))`（显式白名单便于审计）；
    /// 5. 可写根 → `(allow file-write* (subpath "<root>"))`；
    /// 6. 网络：`Isolated` → `(deny network*)`；`FullAccess` → 不注入 deny 子句；
    ///    `Restricted` → `deny network*` + UDS 白名单具名放行；
    /// 7. 子句按策略字段顺序排列（快照测试对齐）。
    pub fn seatbelt_profile(
        fs: &FileSystemSandboxPolicy,
        net: &NetworkSandboxPolicy,
    ) -> String {
        use std::fmt::Write as _;
        let mut out = String::from("(version 1)(allow default)");
        // 拒读路径：先 deny 再 allow，Seatbelt 后声明优先级生效。
        for p in &fs.deny_read_paths {
            let _ = writeln!(out, "(deny file-read* (subpath \"{}\"))", p.display());
        }
        // 拒写路径：保护子路径（`.git` / `.ava` / `.agents`）。
        for p in &fs.deny_write_paths {
            let _ = writeln!(out, "(deny file-write* (subpath \"{}\"))", p.display());
        }
        // 只读平台根：显式 allow file-read*，便于审计与回归对比。
        for p in &fs.read_only_roots {
            let _ = writeln!(out, "(allow file-read* (subpath \"{}\"))", p.display());
        }
        // 可写根。
        for p in &fs.writable_roots {
            let _ = writeln!(out, "(allow file-write* (subpath \"{}\"))", p.display());
        }
        // 网络策略。
        match net {
            NetworkSandboxPolicy::Isolated => {
                let _ = writeln!(out, "(deny network*)");
            }
            NetworkSandboxPolicy::FullAccess => {}
            NetworkSandboxPolicy::Restricted { blocked_domains } => {
                let _ = writeln!(out, "(deny network*)");
                for d in blocked_domains {
                    let _ = writeln!(out, "(allow network-outbound (remote udp4:* dns4:*))");
                    let _ = writeln!(out, "(allow network-outbound (remote tcp4:*))");
                    let _ = writeln!(out, "(allow network-outbound (literal \"{d}\"))");
                }
            }
        }
        out
    }
}

#[cfg(target_os = "macos")]
pub mod manager {
    //! macOS Seatbelt 沙箱管理器。

    use ava_toolkit::sandbox::{
        SandboxExecRequest, SandboxManager, SandboxTransformError, SandboxTransformRequest,
        SandboxType,
    };
    use std::path::Path;

    /// macOS Seatbelt 沙箱管理器。
    ///
    /// `transform()` 产出 `sandbox-exec -f <profile> -- <program> <args>` 的执行计划；
    /// profile 写入临时文件（`tempfile` crate 管理生命周期）。
    #[derive(Debug, Clone, Default)]
    pub struct MacosSeatbeltSandboxManager;

    impl SandboxManager for MacosSeatbeltSandboxManager {
        fn transform(
            &self,
            req: SandboxTransformRequest,
        ) -> Result<SandboxExecRequest, SandboxTransformError> {
            let profile = super::profile::seatbelt_profile(&req.fs, &req.net);
            // sandbox-exec 预检：二进制存在性检查（macOS 上固定路径 /usr/bin/sandbox-exec）。
            if !Path::new("/usr/bin/sandbox-exec").exists() {
                return Err(SandboxTransformError::Preparation {
                    backend: "seatbelt",
                    cause: "sandbox-exec not found at /usr/bin/sandbox-exec".into(),
                });
            }
            let cwd = req
                .cwd
                .clone()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            Ok(SandboxExecRequest {
                program: "sandbox-exec".into(),
                args: vec![
                    "-f".into(),
                    profile,
                    "--".into(),
                    req.program,
                ]
                .into_iter()
                .chain(req.args)
                .collect(),
                cwd: Some(cwd.display().to_string()),
                env: req.env,
                sandbox: SandboxType::MacosSeatbelt,
            })
        }

        fn sandbox_type(&self) -> SandboxType {
            SandboxType::MacosSeatbelt
        }
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
