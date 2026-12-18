//! ava-sandbox：内嵌 OS 级沙箱执行器（原独立 exe，现改为库 crate，由
//! ava-toolkit 进程内直调——不再作为独立程序分发）。
//!
//! 设计：库 crate，暴露 [`run_sandboxed`]；ava-toolkit 的沙箱后端经
//! `spawn_blocking` 调用本库（OS 级隔离实现在本库内，协议序列化开销为 0）。
//!
//! 契约（`SandboxExecResult` 6 字段，与原 JSON stdout 契约同构）：
//! `{ exit_code, stdout, stderr, sandbox_denied, denial_reason, timed_out }`。
//! `sandbox_denied` 为 true 表示命令被沙箱在 OS 层拒绝（如 read-only 下写文件），
//! 上层据此联动升级审批（对齐 dsh escalation 重试流程）；`timed_out` 为 true 表示
//! 命令超时被终止（非权限问题，不参与审批升级）。

pub mod platform;

use std::path::PathBuf;

/// 专用 scratch 根（跨平台约定）：`<OS 临时目录>/ava-scratch`。
///
/// workspace-write 模式的第二个写根（对齐 dsh 的 workspace + /tmp 口径）——
/// Agent 的一次性脚本/探针/中间产物统一放这里，写/删不触发沙箱拒绝；系统
/// 提示词环境段引用同一路径，保证「提示词纪律」与「沙箱影响面」口径一致。
/// 不直接授权整个 OS 临时目录：Windows 下 SetNamedSecurityInfoW 会把 ACE 传播
/// 到全部既有后代，temp 树大且具侵入性。
pub fn scratch_root() -> PathBuf {
    std::env::temp_dir().join("ava-scratch")
}

/// 沙箱模式（对齐 dsh `SandboxMode` 三档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    /// 只读：禁止一切文件写（OS 层强制）。
    ReadOnly,
    /// 工作区可写：仅允许在 `cwd` 下写，禁止越界写。
    WorkspaceWrite,
    /// 全权限：无文件写限制（危险，仅受信任场景）。
    DangerFullAccess,
}

/// 沙箱执行请求（对齐 dsh `SandboxExecRequest` 子集）。
#[derive(Debug, Clone)]
pub struct SandboxExecRequest {
    pub mode: SandboxMode,
    /// 方言可执行名（`bash` / `pwsh`）。
    pub program: String,
    /// 可写根（workspace-write 模式下的允许写目录）。
    pub cwd: PathBuf,
    /// 待执行的命令文本。
    pub command: String,
}

/// 沙箱执行结果（对齐 ava-toolkit `SandboxExecResult`，含 `denial_reason`）。
#[derive(Debug, serde::Serialize)]
pub struct SandboxExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// 命令是否被沙箱在 OS 层拒绝（写越界/只读写）。
    pub sandbox_denied: bool,
    /// 拒绝归因（denied 时非空，截断至 512 字符）。
    pub denial_reason: Option<String>,
    /// 命令超时被终止（非权限问题，不标 denied）。
    pub timed_out: bool,
}

impl SandboxExecResult {
    pub fn ok(exit_code: i32, stdout: String, stderr: String) -> Self {
        Self {
            exit_code,
            stdout,
            stderr,
            sandbox_denied: false,
            denial_reason: None,
            timed_out: false,
        }
    }

    /// 被沙箱在 OS 层拒绝：保留完整管道输出（stdout/stderr 合流），归因截断至
    /// 512 字符。
    pub fn denied(exit_code: i32, output: String, reason: String) -> Self {
        let reason: String = reason.chars().take(512).collect();
        Self {
            exit_code,
            stdout: String::new(),
            stderr: output,
            sandbox_denied: true,
            denial_reason: Some(reason),
            timed_out: false,
        }
    }

    /// 超时被终止：非权限问题，输出完整保留（合流进 stderr 通道）。
    pub fn timed_out(output: String) -> Self {
        Self {
            exit_code: 1,
            stdout: String::new(),
            stderr: output,
            sandbox_denied: false,
            denial_reason: None,
            timed_out: true,
        }
    }
}

/// 在 OS 沙箱内执行请求（平台分发入口）。Err 表示沙箱本身启动失败
/// （非命令失败）。
pub fn run_sandboxed(request: &SandboxExecRequest) -> Result<SandboxExecResult, String> {
    platform::run_sandboxed(request)
}

// 测试全部依赖 Windows-only 沙箱实现（其余平台 run_sandboxed 返回 Err），
// 整个测试模块仅在 Windows 编译。
#[cfg(all(test, windows))]
#[path = "lib_tests.rs"]
mod tests;
