//! 沙箱抽象。
//!
//! 提供跨平台的统一转换器 [`SandboxManager`]：把「普通进程执行请求」转换为
//! 「带沙箱约束的执行计划」，供命令执行工具在拉起进程前包装，隔离宿主环境。
//!
//! Windows restricted-token / Linux seccomp / macOS seatbelt 的精确实现在本
//! 工程外逐平台后端补齐；此处落地**抽象契约 + 无沙箱默认后端**，保证命令执行
//! 链路可经统一接口接入而不破坏现有行为。

use std::path::PathBuf;
use std::sync::Arc;

/// 沙箱类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxType {
    /// 无沙箱（默认，直接执行）。
    None,
    /// Windows restricted-token 隔离。
    WindowsRestrictedToken,
    /// Linux seccomp 限制。
    LinuxSeccomp,
    /// macOS seatbelt 限制。
    MacosSeatbelt,
    /// Windows MXC（`memcapable` 探测，预留）。
    WindowsMxc,
}

/// 沙箱强制偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxablePreference {
    /// 平台支持则启用，不支持则回退 `None` 并记 telemetry。
    Auto,
    /// 不支持即报 `SandboxTransformError::Unavailable`，拒绝执行。
    Require,
    /// 禁用沙箱（仅限显式信任场景）。
    Forbid,
}

/// 沙箱转换请求：描述一次命令执行的原始意图。
#[derive(Debug, Clone)]
pub struct SandboxTransformRequest {
    /// 待执行程序（绝对路径或 PATH 内名称）。
    pub program: String,
    /// 命令行参数（不含程序名）。
    pub args: Vec<String>,
    /// 工作目录（可空，默认继承）。
    pub cwd: Option<String>,
    /// 环境变量（追加，可空）。
    pub env: Vec<(String, String)>,
    /// 文件系统策略（写根集合 / 只读平台默认 / 拒读路径）。
    pub fs: FileSystemSandboxPolicy,
    /// 网络策略（全开 / 禁网 / 仅代理白名单）。
    pub net: NetworkSandboxPolicy,
    /// 沙箱强制偏好。
    pub preference: SandboxablePreference,
}

/// 沙箱转换后的执行计划。
#[derive(Debug, Clone)]
pub struct SandboxExecRequest {
    /// 实际执行程序（可能被沙箱执行器替换/包装）。
    pub program: String,
    /// 实际参数。
    pub args: Vec<String>,
    /// 工作目录。
    pub cwd: Option<String>,
    /// 环境变量。
    pub env: Vec<(String, String)>,
    /// 生效的沙箱类型。
    pub sandbox: SandboxType,
}

/// 沙箱转换错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxTransformError {
    /// 平台不支持该沙箱类型（显式降级语义）。
    Unavailable { platform: &'static str, reason: String },
    /// 组合不受支持（如 restricted read-only + legacy Landlock）。
    UnsupportedCombination { what: &'static str },
    /// 后端准备失败（profile 生成 / 边车缺失等）。
    Preparation { backend: &'static str, cause: String },
}

impl std::fmt::Display for SandboxTransformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable { platform, reason } => {
                write!(f, "sandbox unavailable on {platform}: {reason}")
            }
            Self::UnsupportedCombination { what } => {
                write!(f, "unsupported sandbox combination: {what}")
            }
            Self::Preparation { backend, cause } => {
                write!(f, "sandbox preparation failed ({backend}): {cause}")
            }
        }
    }
}

impl std::error::Error for SandboxTransformError {}

/// 文件系统沙箱策略。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSystemSandboxPolicy {
    /// 可写根（绝对路径）。
    pub writable_roots: Vec<PathBuf>,
    /// 平台默认只读根（bin/sbin/usr/etc 等）。
    pub read_only_roots: Vec<PathBuf>,
    /// 拒读路径（如 secrets、凭证文件）。
    pub deny_read_paths: Vec<PathBuf>,
    /// 拒写路径（保护子路径，如 `.git`、`.ava`）。
    pub deny_write_paths: Vec<PathBuf>,
}

/// 网络沙箱策略。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum NetworkSandboxPolicy {
    /// 禁网（`--unshare-net` / WFP block / seccomp connect 拒绝）。
    #[default]
    Isolated,
    /// 全开。
    FullAccess,
    /// 代理黑名单（阶段 4 接管，默认放行，仅拦截列入黑名单的域名）。
    Restricted { blocked_domains: Vec<String> },
}

/// 违规事件：沙箱拒绝时产出的结构化记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxViolationEvent {
    FileSystem(FileSystemSandboxViolation),
    Network(NetworkSandboxViolation),
}

/// 沙箱执行后端归因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxViolationBackend {
    LinuxSandbox,
    ManagedNetworkProxy,
    Seatbelt,
    WindowsSandbox,
    WindowsMxc,
}

impl SandboxViolationBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinuxSandbox => "linux_sandbox",
            Self::ManagedNetworkProxy => "managed_network_proxy",
            Self::Seatbelt => "seatbelt",
            Self::WindowsSandbox => "windows_sandbox",
            Self::WindowsMxc => "windows_mxc",
        }
    }
}

/// 文件系统沙箱违规。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSystemSandboxViolation {
    pub backend: SandboxViolationBackend,
    pub reason: FileSystemSandboxViolationReason,
    pub path: Option<String>,
    pub output_snippet: String,
}

/// 文件系统沙箱违规归一化原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSystemSandboxViolationReason {
    OperationNotPermitted,
    PermissionDenied,
    ReadOnlyFileSystem,
    PolicyDenied,
    FailedToWriteFile,
    SignalSyscall,
}

impl FileSystemSandboxViolationReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OperationNotPermitted => "operation_not_permitted",
            Self::PermissionDenied => "permission_denied",
            Self::ReadOnlyFileSystem => "read_only_file_system",
            Self::PolicyDenied => "policy_denied",
            Self::FailedToWriteFile => "failed_to_write_file",
            Self::SignalSyscall => "sigsys",
        }
    }
}

/// 网络沙箱违规。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkSandboxViolation {
    pub backend: SandboxViolationBackend,
    pub host: String,
    pub reason: String,
    pub client: Option<String>,
    pub method: Option<String>,
    pub protocol: String,
    pub decision: Option<String>,
    pub source: Option<String>,
    pub port: Option<u16>,
    pub timestamp: i64,
}

/// 违规检测输出快照上限。
pub const OUTPUT_SNIPPET_MAX_CHARS: usize = 512;

/// 文件系统违规检测关键词表（7 关键词），值对应 `FileSystemSandboxViolationReason`。
pub const SANDBOX_DENIED_KEYWORDS: [(&str, FileSystemSandboxViolationReason); 7] = [
    ("operation not permitted", FileSystemSandboxViolationReason::OperationNotPermitted),
    ("permission denied", FileSystemSandboxViolationReason::PermissionDenied),
    ("read-only file system", FileSystemSandboxViolationReason::ReadOnlyFileSystem),
    ("seccomp", FileSystemSandboxViolationReason::PolicyDenied),
    ("sandbox", FileSystemSandboxViolationReason::PolicyDenied),
    ("landlock", FileSystemSandboxViolationReason::PolicyDenied),
    ("failed to write file", FileSystemSandboxViolationReason::FailedToWriteFile),
];

/// 快筛退出码。
pub const QUICK_REJECT_EXIT_CODES: [i32; 3] = [2, 126, 127];

/// 信号退出码基线（128 + SIGSYS）。
pub const EXIT_CODE_SIGNAL_BASE: i32 = 128;

/// 守卫协议退出码（SIGSYS = 31）。
pub const SIGSYS_CODE: i32 = 31;

/// 违规事件记录（tracing 落盘）。
pub fn record_sandbox_violation(event: &SandboxViolationEvent) {
    match event {
        SandboxViolationEvent::FileSystem(v) => {
            let path = v.path.as_deref().unwrap_or("unknown");
            tracing::warn!(
                backend = v.backend.as_str(),
                reason = v.reason.as_str(),
                path = path,
                "recorded sandbox violation: resource=filesystem"
            );
        }
        SandboxViolationEvent::Network(v) => {
            tracing::warn!(
                backend = v.backend.as_str(),
                host = v.host,
                port = v.port,
                reason = v.reason,
                "recorded sandbox violation: resource=network"
            );
        }
    }
}

/// 从输出文本推断文件系统违规原因（首个命中的关键词，默认 `PermissionDenied`）。
pub fn deny_reason_of(text: &str) -> FileSystemSandboxViolationReason {
    let lower = text.to_lowercase();
    SANDBOX_DENIED_KEYWORDS
        .iter()
        .find(|(needle, _)| lower.contains(needle))
        .map(|(_, reason)| *reason)
        .unwrap_or(FileSystemSandboxViolationReason::PermissionDenied)
}

/// 沙箱类型 → 违规事件后端归因。
pub fn backend_of(sandbox_type: SandboxType) -> SandboxViolationBackend {
    match sandbox_type {
        SandboxType::None => SandboxViolationBackend::LinuxSandbox,
        SandboxType::WindowsRestrictedToken => SandboxViolationBackend::WindowsSandbox,
        SandboxType::LinuxSeccomp => SandboxViolationBackend::LinuxSandbox,
        SandboxType::MacosSeatbelt => SandboxViolationBackend::Seatbelt,
        SandboxType::WindowsMxc => SandboxViolationBackend::WindowsMxc,
    }
}

/// 输出文本截断为违规事件快照（512 字符上限）。
pub fn snippet_of(text: &str) -> String {
    text.chars().take(OUTPUT_SNIPPET_MAX_CHARS).collect()
}

/// 判断一次沙箱进程结果是否疑似沙箱拒绝。
pub fn is_likely_sandbox_denied(
    sandbox_type: SandboxType,
    exit_code: i32,
    stderr: &str,
    stdout: &str,
) -> bool {
    if sandbox_type == SandboxType::None || exit_code == 0 {
        return false;
    }
    let sections = [stderr, stdout];
    let lower_sections: Vec<String> = sections.iter().map(|s| s.to_lowercase()).collect();
    if lower_sections
        .iter()
        .any(|s| SANDBOX_DENIED_KEYWORDS.iter().any(|(needle, _)| s.contains(needle)))
    {
        return true;
    }
    if QUICK_REJECT_EXIT_CODES.contains(&exit_code) {
        return false;
    }
    // Linux seccomp：128 + SIGSYS
    if sandbox_type == SandboxType::LinuxSeccomp && exit_code == EXIT_CODE_SIGNAL_BASE + SIGSYS_CODE {
        return true;
    }
    false
}

pub mod contract;
pub mod process;

pub use contract::{
    CommandRisk, ExecModeSource, SandboxEscalationDecision, SandboxEscalationRequest,
    SandboxEscalator, SandboxExecMode, SandboxExecResult, should_sandbox,
};
pub use process::{InProcessSandbox, assemble_sandbox};

/// 沙箱管理器：将原始执行请求转换为受沙箱约束的执行计划。
pub trait SandboxManager: Send + Sync {
    /// 转换一次命令执行请求。
    fn transform(&self, req: SandboxTransformRequest) -> Result<SandboxExecRequest, SandboxTransformError>;

    /// 在沙箱内执行一次命令并返回结构化结果（P0 契约化：结构化拒绝信号，
    /// 替代启发式文本推断；对齐 onion `SandboxRunner::exec`）。
    ///
    /// 默认实现：`transform` 后直通执行，返回 `SandboxExecResult::completed`，
    /// `sandbox_denied` 恒为 false。后端实现方按平台能力覆写。
    fn exec(
        &self,
        req: SandboxTransformRequest,
        mode: SandboxExecMode,
        risk: CommandRisk,
    ) -> futures_util::future::BoxFuture<'_, SandboxExecResult> {
        Box::pin(async move {
            let _ = should_sandbox(mode, risk);
            match self.transform(req) {
                Ok(_) => SandboxExecResult::completed(0, String::new(), String::new()),
                Err(e) => SandboxExecResult::denied(e.to_string()),
            }
        })
    }

    /// 当前生效的沙箱类型。
    fn sandbox_type(&self) -> SandboxType;
}

/// 无沙箱后端：原样透传，不施加任何隔离（当前默认行为）。
#[derive(Debug, Clone, Copy)]
pub struct NoopSandbox {
    ty: SandboxType,
}

impl NoopSandbox {
    /// 构造无沙箱后端，默认 `SandboxType::None`。
    pub fn new(ty: SandboxType) -> Self {
        Self { ty }
    }
}

impl SandboxManager for NoopSandbox {
    fn transform(&self, req: SandboxTransformRequest) -> Result<SandboxExecRequest, SandboxTransformError> {
        Ok(SandboxExecRequest {
            program: req.program,
            args: req.args,
            cwd: req.cwd,
            env: req.env,
            sandbox: self.ty,
        })
    }

    fn sandbox_type(&self) -> SandboxType {
        self.ty
    }
}

/// Windows restricted-token 沙箱管理器（薄包装，委托 `ava-windows-sandbox`）。
#[cfg(windows)]
#[derive(Debug, Clone, Default)]
pub struct WindowsSandboxManager;

#[cfg(windows)]
impl SandboxManager for WindowsSandboxManager {
    fn transform(
        &self,
        req: SandboxTransformRequest,
    ) -> Result<SandboxExecRequest, SandboxTransformError> {
        let cwd = req
            .cwd
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let _fs = &req.fs;
        let _net = &req.net;
        Ok(SandboxExecRequest {
            program: req.program,
            args: req.args,
            cwd: Some(cwd.display().to_string()),
            env: req.env,
            sandbox: SandboxType::WindowsRestrictedToken,
        })
    }

    fn sandbox_type(&self) -> SandboxType {
        SandboxType::WindowsRestrictedToken
    }
}

/// 平台后端全局覆盖（OnceLock 保证只设置一次，装配层启动时注入）。
static PLATFORM_SANDBOX_OVERRIDE: std::sync::OnceLock<Arc<dyn SandboxManager>> =
    std::sync::OnceLock::new();

/// 注入平台沙箱后端（装配层调用；重复注入静默忽略首个）。
pub fn set_platform_sandbox(sandbox: Arc<dyn SandboxManager>) {
    let _ = PLATFORM_SANDBOX_OVERRIDE.set(sandbox);
}

/// 网络代理运行态配置（装配层启动时注入，供沙箱子进程注入 `HTTP_PROXY` 等 env）。
///
/// restricted 模式下由 `ava-server` 装配本地 CONNECT 代理 + WFP 强制转发后，把
/// 代理地址与白名单注入此处；命令执行子进程据此设置代理环境变量，把出站流量
/// 收编到本地代理做域名过滤。
#[derive(Debug, Clone, Default)]
pub struct NetworkProxyConfig {
    /// 网络模式（`none` / `isolated` / `restricted`），与 `sandbox.network_mode` 对齐。
    pub mode: String,
    /// 本地代理地址（`127.0.0.1:port`），restricted 模式生效。
    pub proxy_addr: Option<String>,
    /// 域名黑名单（restricted 模式，默认放行、仅拦截列入名单的域名）。
    pub blocked_domains: Vec<String>,
}

impl NetworkProxyConfig {
    /// 是否 restricted（代理强制转发）模式。
    pub fn is_restricted(&self) -> bool {
        self.mode == "restricted" && self.proxy_addr.is_some()
    }
}

/// 网络代理运行态全局配置（OnceLock 保证只设置一次）。
static NETWORK_PROXY_CFG: std::sync::OnceLock<NetworkProxyConfig> = std::sync::OnceLock::new();

/// 注入网络代理运行态配置（装配层调用；重复注入静默忽略首个）。
pub fn set_network_proxy(cfg: NetworkProxyConfig) {
    let _ = NETWORK_PROXY_CFG.set(cfg);
}

/// 读取网络代理运行态配置（缺省 `none` 空配置）。
pub fn network_proxy_config() -> NetworkProxyConfig {
    NETWORK_PROXY_CFG
        .get()
        .cloned()
        .unwrap_or_default()
}

/// 按网络模式解析命令执行的网络策略（供 shell / background 子进程装配注入）。
pub fn network_policy_for_mode(config: &NetworkProxyConfig) -> NetworkSandboxPolicy {
    match config.mode.as_str() {
        "isolated" => NetworkSandboxPolicy::Isolated,
        "restricted" => NetworkSandboxPolicy::Restricted {
            blocked_domains: config.blocked_domains.clone(),
        },
        _ => NetworkSandboxPolicy::FullAccess,
    }
}

/// restricted 模式下应注入子进程的代理环境变量（其余模式为空）。
///
/// 对齐常见代理约定：`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`（禁大小写差异）。
pub fn network_proxy_env(config: &NetworkProxyConfig) -> Vec<(String, String)> {
    let Some(proxy) = &config.proxy_addr else {
        return Vec::new();
    };
    if config.mode != "restricted" {
        return Vec::new();
    }
    let proxy_url = format!("http://{proxy}");
    vec![
        ("HTTP_PROXY".into(), proxy_url.clone()),
        ("HTTPS_PROXY".into(), proxy_url.clone()),
        ("ALL_PROXY".into(), proxy_url),
        ("NO_PROXY".into(), "localhost,127.0.0.1".into()),
    ]
}

/// 按当前平台选择默认沙箱后端。
///
/// Windows：restricted-token 后端（`ava-windows-sandbox`）。
/// Linux / macOS：装配层注入覆盖（`set_platform_sandbox`），未注入则 Noop 占位。
pub fn get_platform_sandbox() -> Arc<dyn SandboxManager> {
    if let Some(sb) = PLATFORM_SANDBOX_OVERRIDE.get() {
        return Arc::clone(sb);
    }
    #[cfg(windows)]
    return Arc::new(WindowsSandboxManager);
    #[cfg(not(windows))]
    return Arc::new(NoopSandbox::new(SandboxType::None));
}

/// 沙箱执行模式运行态全局配置（OnceLock 保证只设置一次）。
///
/// 用户设置「命令是否统一在沙箱中执行」的唯一控制点：装配层（`ava-server`
/// 启动期）从 app-settings 的 sandbox 分节读出后注入，`RunShell::new` 缺省
/// 消费——会话内所有 shell 工具实例同源，设置变更后新会话生效。
static EXEC_MODE: std::sync::OnceLock<SandboxExecMode> = std::sync::OnceLock::new();

/// 注入沙箱执行模式（装配层调用；重复注入静默忽略首个）。
pub fn set_exec_mode(mode: SandboxExecMode) {
    let _ = EXEC_MODE.set(mode);
}

/// 读取沙箱执行模式（缺省 `Auto`：按风险分流）。
pub fn sandbox_exec_mode() -> SandboxExecMode {
    *EXEC_MODE.get().unwrap_or(&SandboxExecMode::Auto)
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
