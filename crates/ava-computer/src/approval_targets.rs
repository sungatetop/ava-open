//! 审批目标识别：把电脑操作类调用归一为「授权单位」，供业务层做应用级托管。
//!
//! 决策见 `docs/ava-computer/decisions/adr-018-app-level-trust-for-computer-ops.md`：
//! 电脑操作的天然授权单位是**应用**与**能力**，不是单个动作。业务层（`ava-server`）
//! 在审批钩子里调用 [`CuaApprovalTargets::classify`] 得到 [`CuaAskTarget`]，据此决定
//! 免批（应用已授权 / 会话能力已授予）、只读放行，或弹一张应用级卡片。
//!
//! 应用身份由本模块反查（`app_id` 快路径 → `ref` 的 pid → 窗口标题），因此模型不必
//! 携带 `app_id` 也能享受应用级托管（ADR-018 D2）。

use serde_json::Value;

use crate::app_identity::AppIdentity;
use crate::computer_tool::{READ_ONLY_ACTIONS, SYSTEM_INPUT_ACTIONS};

#[cfg(any(windows, target_os = "macos"))]
use std::sync::Arc;

#[cfg(any(windows, target_os = "macos"))]
use crate::app_discovery::{identity_of_pid, identity_of_window_title, resolve_app_identity};
#[cfg(any(windows, target_os = "macos"))]
use crate::app_identity::UNKNOWN_APP_KEY;
#[cfg(any(windows, target_os = "macos"))]
use crate::ui_state::UiState;

/// 一次电脑操作调用的审批目标（即授权单位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CuaAskTarget {
    /// 非电脑操作类工具：不参与电脑操作托管，交回既有判定流程。
    None,
    /// 只读观测动作（`screenshot` / `wait` / `cursor_position`）：无需授权（ADR-018 D3）。
    ReadOnly,
    /// 已识别目标应用：按 `app_key` 判定应用级授权（ADR-018 D1/D4）。
    App(AppIdentity),
    /// 系统级键鼠注入且无已授权目标应用：按会话能力询问一次（ADR-018 D5）。
    SystemInput,
    /// 目标应用身份无法识别（如管理员权限进程）：按会话能力询问一次（ADR-018 D6）。
    UnknownApp,
}

impl CuaAskTarget {
    /// 审计用类别标签（`approval/asked` payload 的 `cua_kind`）。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ReadOnly => "read_only",
            Self::App(_) => "app",
            Self::SystemInput => "system_input",
            Self::UnknownApp => "unknown_app",
        }
    }
}

/// 电脑操作调用的目标识别器：持有语义化桌面工具的共享 ref 登记表，
/// 用 `ref` → `pid` → 应用身份反查目标应用。
///
/// 由 [`crate::ui_toolset`] 与工具集一起产出（同一 `Arc<UiState>`，避免两份登记表），
/// 业务层注入审批桥与审批器。无桌面语义能力的平台上无 `UiAction` 工具，
/// `ref` 反查恒为空，识别结果退化为「按参数快路径」或 [`CuaAskTarget::UnknownApp`]。
#[derive(Clone, Default)]
pub struct CuaApprovalTargets {
    #[cfg(any(windows, target_os = "macos"))]
    state: Option<Arc<UiState>>,
}

impl CuaApprovalTargets {
    /// 绑定语义化桌面工具的共享 ref 登记表。
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn new(state: Arc<UiState>) -> Self {
        Self { state: Some(state) }
    }

    /// 识别一次调用的审批目标。
    ///
    /// 只读判定与 `computer` 键鼠判定不依赖登记表；`UiAction` 的 `ref` 反查需要
    /// 登记表——未绑定或 ref 已失效（旧快照）时按 [`CuaAskTarget::UnknownApp`]
    /// 处理：宁可多问一次，也不误放行到未识别的应用。
    pub fn classify(&self, tool_name: &str, arguments: &Value) -> CuaAskTarget {
        match tool_name {
            "UiAction" => self.classify_ui_action(arguments),
            "computer" => classify_computer(arguments),
            _ => CuaAskTarget::None,
        }
    }

    /// `UiAction`：`app_id` 快路径 → `ref` 的 pid 反查（ADR-018 D2）。
    #[cfg(any(windows, target_os = "macos"))]
    fn classify_ui_action(&self, arguments: &Value) -> CuaAskTarget {
        if let Some(identity) = app_id_of(arguments).and_then(resolve_app_identity) {
            return target_of_identity(identity);
        }
        self.ref_identity(arguments)
            .map_or(CuaAskTarget::UnknownApp, target_of_identity)
    }

    /// 无桌面语义能力的平台没有 `UiAction` 工具（同名调用不可能出现）。
    #[cfg(not(any(windows, target_os = "macos")))]
    fn classify_ui_action(&self, arguments: &Value) -> CuaAskTarget {
        let _ = arguments;
        CuaAskTarget::None
    }

    /// `ref` → 登记项 pid → 应用身份（`app_id` 缺失时的主路径）。
    #[cfg(any(windows, target_os = "macos"))]
    fn ref_identity(&self, arguments: &Value) -> Option<AppIdentity> {
        let ref_id = arguments.get("ref").and_then(Value::as_u64)? as u32;
        let pid = self.state.as_ref()?.entry(ref_id)?.pid;
        Some(identity_of_pid(pid))
    }
}

/// `computer`：只读动作 → 目标应用 → 系统键鼠注入。
fn classify_computer(arguments: &Value) -> CuaAskTarget {
    let Some(action) = arguments.get("action").and_then(Value::as_str) else {
        return CuaAskTarget::None;
    };
    if READ_ONLY_ACTIONS.contains(&action) {
        return CuaAskTarget::ReadOnly;
    }
    if !SYSTEM_INPUT_ACTIONS.contains(&action) {
        return CuaAskTarget::None;
    }
    // 定向到已知应用且可识别身份时按应用托管；否则视为无目标的系统键鼠注入。
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(identity) = app_identity_of_args(arguments) {
        return target_of_identity(identity);
    }
    CuaAskTarget::SystemInput
}

/// 参数里的非空 `app_id`（ListApps 稳定标识）。
#[cfg(any(windows, target_os = "macos"))]
fn app_id_of(arguments: &Value) -> Option<&str> {
    arguments
        .get("app_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// `computer` 参数里的目标应用身份：`app_id` 优先，其次 `window_title` 精确匹配。
#[cfg(any(windows, target_os = "macos"))]
fn app_identity_of_args(arguments: &Value) -> Option<AppIdentity> {
    if let Some(identity) = app_id_of(arguments).and_then(resolve_app_identity) {
        return Some(identity);
    }
    identity_of_window_title(arguments.get("window_title").and_then(Value::as_str)?)
}

/// 身份归一：`app_key` 不可识别时降级为 [`CuaAskTarget::UnknownApp`]
/// （该类别永不落盘，只能按会话托管，见 ADR-018 D6）。
#[cfg(any(windows, target_os = "macos"))]
fn target_of_identity(identity: AppIdentity) -> CuaAskTarget {
    if identity.app_key == UNKNOWN_APP_KEY {
        CuaAskTarget::UnknownApp
    } else {
        CuaAskTarget::App(identity)
    }
}

#[cfg(test)]
#[path = "approval_targets_tests.rs"]
mod tests;
