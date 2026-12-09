//! ava Windows restricted-token 沙箱后端 — restricted-token + ACL 链路：
//! - winutil：宽字符 / SID / 命令行引用
//! - token：`CreateRestrictedToken` 创建受限 token，绑定 capability SID
//! - acl：路径级 deny-read / deny-write ACE
//! - process：`CreateProcessAsUserW` + Job Object 拉起子进程
//! - manager：构造沙箱执行计划（透传请求，标记沙箱类型）

#[cfg(target_os = "windows")]
pub mod acl;
#[cfg(target_os = "windows")]
pub mod process;
#[cfg(target_os = "windows")]
pub mod token;
#[cfg(target_os = "windows")]
pub mod winutil;
#[cfg(target_os = "windows")]
pub mod proxy;
#[cfg(target_os = "windows")]
pub mod wfp;

#[cfg(target_os = "windows")]
pub mod manager {
    /// Windows restricted-token 沙箱管理器。
    ///
    /// 阶段 3 冒烟：`transform()` 透传请求并标记沙箱类型；真实隔离在
    /// `spawn_sandboxed_process` 侧落地（受限 token + ACL + Job Object）。
    #[derive(Debug, Clone)]
    pub struct WindowsSandboxManager {
        /// 是否安装网络拦截（阶段 4 接入 WFP 后置为 true）。
        network_isolation: bool,
    }

    impl WindowsSandboxManager {
        pub fn new() -> Self {
            Self {
                network_isolation: false,
            }
        }

        /// 启用网络隔离（阶段 4 WFP 接入后由 `ava-server` 配置驱动）。
        pub fn with_network_isolation(mut self, enabled: bool) -> Self {
            self.network_isolation = enabled;
            self
        }
    }

    impl Default for WindowsSandboxManager {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub mod stub {
    /// 非 Windows 平台的占位实现。
    #[derive(Debug, Clone, Copy)]
    pub struct WindowsSandboxManager;

    impl WindowsSandboxManager {
        pub fn new() -> Self {
            Self
        }

        /// 启用网络隔离（阶段 4 WFP 接入后由 `ava-server` 配置驱动）。
        pub fn with_network_isolation(self, _enabled: bool) -> Self {
            self
        }
    }

    impl Default for WindowsSandboxManager {
        fn default() -> Self {
            Self
        }
    }
}

#[cfg(target_os = "windows")]
pub use manager::WindowsSandboxManager as PlatformSandboxManager;

#[cfg(not(target_os = "windows"))]
pub use stub::WindowsSandboxManager as PlatformSandboxManager;
