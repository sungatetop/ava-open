//! 进程内沙箱后端：直调 `ava-sandbox` 库（不再 spawn 独立 exe——原可插拔
//! exe 已内嵌为本 crate 依赖，OS 级隔离实现移入 `ava-sandbox` 库内部，
//! 协议类型零拷贝、零序列化）。
//!
//! ## 装配语义
//!
//! - 装配层直接构造 [`InProcessSandbox`]（无 exe 路径依赖）；
//! - 平台未实现时（非 Windows）回退 transform-only 链路，
//!   保持向后兼容。

use std::path::PathBuf;
use std::sync::Arc;

use ava_sandbox::{SandboxExecRequest, SandboxMode};
use futures_util::future::BoxFuture;

use super::contract::{CommandRisk, SandboxExecMode, SandboxExecResult, should_sandbox};
use super::{
    SandboxExecRequest as ToolkitExecRequest, SandboxManager, SandboxTransformError,
    SandboxTransformRequest, SandboxType,
};

/// 进程内沙箱后端：`tokio::task::spawn_blocking` 包裹 OS 级隔离执行
/// （Windows restricted token 创建是阻塞调用，不能占死 async 线程）。
#[derive(Debug, Clone)]
pub struct InProcessSandbox;

impl InProcessSandbox {
    /// 构造进程内沙箱后端（无外部依赖，恒可用）。
    pub fn new() -> Self {
        Self
    }
}

impl Default for InProcessSandbox {
    fn default() -> Self {
        Self::new()
    }
}

impl SandboxManager for InProcessSandbox {
    fn transform(
        &self,
        req: SandboxTransformRequest,
    ) -> Result<ToolkitExecRequest, SandboxTransformError> {
        // 透传（P0 契约：transform 仍走原链路，exec 才走沙箱）。
        Ok(ToolkitExecRequest {
            program: req.program,
            args: req.args,
            cwd: req.cwd,
            env: req.env,
            sandbox: SandboxType::WindowsRestrictedToken,
        })
    }

    fn exec(
        &self,
        req: SandboxTransformRequest,
        mode: SandboxExecMode,
        risk: CommandRisk,
    ) -> BoxFuture<'_, SandboxExecResult> {
        Box::pin(async move {
            let _ = should_sandbox(mode, risk); // 调用方已决策；此处仅消费语义。
            let mode_label = match mode {
                SandboxExecMode::DirectAll => SandboxMode::DangerFullAccess,
                SandboxExecMode::Auto if risk == CommandRisk::ReadOnly => SandboxMode::ReadOnly,
                _ => SandboxMode::WorkspaceWrite,
            };

            let cwd = req
                .cwd
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            // 契约：args[0] 为待执行的命令文本（单元素约定）。
            let command = req.args.join(" ");
            let program = req.program.clone();

            let native = tokio::task::spawn_blocking(move || {
                let request = SandboxExecRequest {
                    mode: mode_label,
                    program,
                    cwd,
                    command,
                };
                ava_sandbox::run_sandboxed(&request)
            })
            .await;

            match native {
                Ok(Ok(result)) => SandboxExecResult {
                    exit_code: result.exit_code,
                    stdout: result.stdout,
                    stderr: result.stderr,
                    sandbox_denied: result.sandbox_denied,
                    denial_reason: result.denial_reason,
                    timed_out: result.timed_out,
                },
                Ok(Err(message)) => SandboxExecResult::denied(message),
                Err(join_error) => SandboxExecResult::denied(format!(
                    "sandbox task join failed: {join_error}"
                )),
            }
        })
    }

    fn sandbox_type(&self) -> SandboxType {
        SandboxType::WindowsRestrictedToken
    }
}

/// 沙箱装配：恒返回进程内后端（`InProcessSandbox`）。
///
/// Windows 上 OS 级隔离由 `ava-sandbox` 库内部实现；非 Windows 平台
/// `run_sandboxed` 显式报「未实现」，由调用方按 denied 语义处理。
pub fn assemble_sandbox() -> Arc<dyn SandboxManager> {
    Arc::new(InProcessSandbox::new())
}
