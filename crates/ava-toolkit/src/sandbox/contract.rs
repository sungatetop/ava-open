//! 沙箱执行契约（P0，对齐 dsh `SandboxProvider.confine` seam 设计）。
//!
//! ## 消灭启发式检测
//!
//! 旧链路：命令执行 → spawn → `is_likely_sandbox_denied` 关键词快筛 → 猜测拒绝。
//! 新链路：命令执行 → `SandboxManager::exec()` → 沙箱执行器返回结构化
//! [`SandboxExecResult`]（`sandbox_denied` / `denial_reason` 明确字段）→ 上层
//! 据此联动审批升级（fail-closed）。
//!
//! ## 执行模式语义（`exec_mode`，用户设置「命令是否统一在沙箱中执行」）
//!
//! - `sandboxed`：命令**统一**经沙箱执行器执行（全部包装，OS 层强制）；
//! - `direct`：命令**统一**沙箱外执行（信任场景，直通）；
//! - `auto`（缺省）：按风险分流——写类命令（写文件/改配置/装包）走沙箱，
//!   纯读命令直通。
//!
//! 三档语义对齐 `SandboxablePreference`：`auto` = Auto，`sandboxed` = Require，
//! `direct` = Forbid。

/// 沙箱执行模式（用户设置「命令是否统一在沙箱中执行」的唯一控制点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxExecMode {
    /// 按风险分流：写类命令走沙箱，纯读直通（默认）。
    Auto,
    /// 统一沙箱内：所有命令一律经沙箱执行器执行。
    SandboxAll,
    /// 统一沙箱外：所有命令一律直通执行（信任场景）。
    DirectAll,
}

impl SandboxExecMode {
    /// 从设置字符串解析（缺省 `auto`）。
    pub fn parse(s: &str) -> Self {
        match s {
            "sandboxed" => Self::SandboxAll,
            "direct" => Self::DirectAll,
            _ => Self::Auto,
        }
    }

    /// 序列化为设置字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::SandboxAll => "sandboxed",
            Self::DirectAll => "direct",
        }
    }
}

/// 沙箱执行器统一输出（对齐 onion `SandboxExecResult`）。
///
/// `sandbox_denied` 为 `true` 表示命令被沙箱在 OS 层拒绝（fail-closed：上层据此
/// 联动审批升级，不再靠关键词猜测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// 命令是否被沙箱在 OS 层拒绝。
    pub sandbox_denied: bool,
    /// 拒绝归因（`sandbox_denied == true` 时非空）。
    pub denial_reason: Option<String>,
    /// 命令超时被终止（非权限问题，不参与审批升级）。
    pub timed_out: bool,
}

impl SandboxExecResult {
    /// 正常完成（未被沙箱拒绝）。
    pub fn completed(exit_code: i32, stdout: String, stderr: String) -> Self {
        Self {
            exit_code,
            stdout,
            stderr,
            sandbox_denied: false,
            denial_reason: None,
            timed_out: false,
        }
    }

    /// 被沙箱拒绝。
    pub fn denied(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            exit_code: -1,
            stdout: String::new(),
            stderr: reason.clone(),
            sandbox_denied: true,
            denial_reason: Some(reason),
            timed_out: false,
        }
    }

    /// 超时被终止（非权限问题）。
    pub fn timed_out(output: impl Into<String>) -> Self {
        Self {
            exit_code: 1,
            stdout: String::new(),
            stderr: output.into(),
            sandbox_denied: false,
            denial_reason: None,
            timed_out: true,
        }
    }
}

/// 命令风险分类（`SandboxExecMode::Auto` 分流依据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRisk {
    /// 纯读命令（ls/cat/git status 等）：沙箱外直通即可。
    ReadOnly,
    /// 写类命令（写文件/改配置/装包/网络）：走沙箱执行器。
    Mutating,
}

impl CommandRisk {
    /// 按命令文本启发式分类（首个命中写类关键词 → `Mutating`，否则 `ReadOnly`）。
    ///
    /// 关键词表对齐常见写操作动词（mkdir/rm/mv/cp/tee/重定向/chmod/装包/git 变更族）。
    pub fn of(command: &str) -> Self {
        const MUTATING_KEYWORDS: [&str; 20] = [
            "rm", "rmdir", "mv", "cp", "mkdir", "touch", "tee", "truncate", "chmod", "chown",
            "Set-Content", "Add-Content", "Out-File", "New-Item", "Remove-Item", "git add",
            "git commit", "git push", "git checkout", "git reset",
        ];
        let lower = command.to_lowercase();
        if MUTATING_KEYWORDS
            .iter()
            .any(|needle| lower.contains(&needle.to_lowercase()))
        {
            Self::Mutating
        } else {
            Self::ReadOnly
        }
    }
}

/// 按模式 + 风险决策是否走沙箱。
pub fn should_sandbox(mode: SandboxExecMode, risk: CommandRisk) -> bool {
    match mode {
        SandboxExecMode::SandboxAll => true,
        SandboxExecMode::DirectAll => false,
        SandboxExecMode::Auto => risk == CommandRisk::Mutating,
    }
}

/// 执行模式动态源：每次命令执行前解析生效沙箱模式（会话审批档位联动 seam）。
///
/// 实现方预期：宿主侧把「审批档位 → 沙箱模式」的映射封装在此（如 Full 档
/// 完全放行映射为 [`SandboxExecMode::DirectAll`]），`RunShell` 执行前调用
/// [`Self::effective_exec_mode`]，优先于静态 `exec_mode` 设置；无动态源时
/// 维持静态设置。
pub trait ExecModeSource: Send + Sync {
    /// 当前生效的沙箱执行模式。
    fn effective_exec_mode(&self) -> SandboxExecMode;
}

/// 沙箱拒绝升级请求（fail-closed 升级通道的载荷，对齐 onion escalation seam）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxEscalationRequest {
    /// 原命令（模型面展示 + 常驻授权匹配键）。
    pub command: String,
    /// 沙箱拒绝归因（审批卡 reason，如 `access-denied`）。
    pub denial_reason: String,
    /// 原工具调用 id（宿主据此派生升级审批的独立回填键）。
    pub tool_call_id: Option<String>,
}

/// 升级决策（宿主审批回执）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxEscalationDecision {
    /// 允许一次：本次命令以直通模式重放。
    AllowedOnce,
    /// 拒绝：fail-closed，拒绝结果原样回填。
    Denied,
}

/// 沙箱拒绝升级器：`sandbox_denied` 时请求宿主审批的 seam（dyn 安全，宿主
/// 注入审批通道）。
///
/// 实现方预期：宿主侧（如 ava-server）封装「先查常驻授权 → 下发审批事件 →
/// 等待回执」链路；toolkit 侧 `RunShell` 在沙箱拒绝后调用本端口，allowed →
/// 以直通模式重放，deny → fail-closed。未注入升级器时维持 fail-closed。
pub trait SandboxEscalator: Send + Sync {
    /// 请求宿主审批；异步方法以 [`futures_util::future::BoxFuture`] 声明（dyn 安全）。
    fn escalate<'a>(
        &'a self,
        req: &'a SandboxEscalationRequest,
    ) -> futures_util::future::BoxFuture<'a, SandboxEscalationDecision>;
}
