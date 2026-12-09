//! 审批档位 → 沙箱执行模式映射（档位与沙箱层的联动 seam）。

use std::sync::Arc;

use ava_toolkit::sandbox::{ExecModeSource, SandboxExecMode};

use super::state::SessionModeState;
use super::types::ApprovalTier;

/// 审批档位 → 沙箱执行模式映射（档位与沙箱层的联动 seam）。
///
/// `Full` 档是用户显式的「完全放行」，语义必须贯穿到执行层：沙箱模式映射为
/// [`SandboxExecMode::DirectAll`]（命令真正直通执行），否则会出现「审批不弹窗
/// 但命令仍被沙箱拦截」的设置与行为不一致。其余档位维持静态基线模式
/// （`Auto` 按风险分流 / `SandboxAll` 全量沙箱 / `DirectAll` 全量直通）。
pub struct TierExecModeSource {
    /// 会话权限状态（档位单一事实源；档位切换即时生效）。
    state: Arc<SessionModeState>,
    /// 非 `Full` 档的基线沙箱模式（来自全局静态设置）。
    base: SandboxExecMode,
}

impl TierExecModeSource {
    /// 以会话状态 + 基线模式构造。
    pub fn new(state: Arc<SessionModeState>, base: SandboxExecMode) -> Self {
        Self { state, base }
    }
}

impl ExecModeSource for TierExecModeSource {
    fn effective_exec_mode(&self) -> SandboxExecMode {
        match self.state.tier() {
            ApprovalTier::Full => SandboxExecMode::DirectAll,
            _ => self.base,
        }
    }
}
