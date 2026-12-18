//! Computer Use 工具集：桌面自动化（屏幕截图 + 键鼠控制 + UIA/AX 语义操作 + 委派子智能体）。
//!
//! - [`computer`](ComputerTool)：底层原子工具，直接截屏 / 控制鼠标键盘。
//! - [`ListApps`]（Windows/macOS）：可见应用发现，返回稳定 `app_id` 供 `UiSnapshot` 定位。
//! - [`UiSnapshot`]（Windows/macOS）：语义化观测——Windows 走 UIA 读树，macOS 走 AX
//!   （ADR-008 M2）；[`UiAction`]（Windows）按 ref 执行 pattern 动作，macOS 待 M3。
//! - [`computer_use`](ComputerUseTool)：高层委派工具，将复杂桌面任务委派给专用子智能体。

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use ava_harness::tool::{AgentTool, AgentToolResult};
use ava_providers::types::ContentBlock;

pub use app_identity::{
    normalize_app_key, AppConsent, AppConsentGate, AppIdentity, UNKNOWN_APP_KEY,
};
pub use computer_tool::{ComputerTool, SystemInputGate, WindowAccess, WindowAccessHook};
pub use computer_use_tool::ComputerUseTool;
pub use input_gap::{IdleProbe, InputGap};
#[cfg(any(windows, target_os = "macos"))]
pub use list_apps_tool::ListAppsTool;
#[cfg(any(windows, target_os = "macos"))]
pub use ui_action_tool::UiActionTool;
#[cfg(any(windows, target_os = "macos"))]
pub use ui_snapshot_tool::UiSnapshotTool;

#[cfg(any(windows, target_os = "macos"))]
mod app_discovery;
mod app_identity;
mod ax_api;
mod ax_events;
#[cfg(target_os = "macos")]
mod ax_worker;
mod background_input;
#[cfg(windows)]
mod background_protocol;
mod blocking;
mod computer_tool;
mod computer_use_tool;
mod desktop_activity;
mod input_gap;
#[cfg(any(windows, target_os = "macos"))]
mod list_apps_tool;
pub mod preview;
#[cfg(any(windows, target_os = "macos"))]
mod ui_action_tool;
#[cfg(any(windows, target_os = "macos"))]
mod ui_backend;
#[cfg(any(windows, target_os = "macos"))]
mod ui_snapshot_tool;
#[cfg(any(windows, target_os = "macos"))]
mod ui_state;
#[cfg(windows)]
mod uia_worker;
mod window_capture;

/// macOS 桌面控制权限状态（ADR-008 D10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopPermissions {
    /// 辅助功能：AX 树读取、语义动作与 CGEvent 定向投递。
    pub accessibility: bool,
    /// 屏幕录制：窗口标题与窗口截图。
    pub screen_recording: bool,
}

/// 查询当前进程的桌面控制权限，不触发系统授权弹窗。
///
/// Windows 等其他平台没有这两项 macOS 专用门禁，因此恒为已授权。
pub fn desktop_permissions() -> DesktopPermissions {
    #[cfg(target_os = "macos")]
    {
        DesktopPermissions {
            accessibility: ax_api::accessibility_trusted(),
            screen_recording: ax_api::screen_capture_access_granted(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        DesktopPermissions {
            accessibility: true,
            screen_recording: true,
        }
    }
}

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
pub(crate) fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 系统缓存目录下的 `ava/screens` 根（截图落盘目录，避免污染工作空间）。
///
/// 跨平台解析：
/// - Windows：`%LOCALAPPDATA%\ava\screens`
/// - macOS：`~/Library/Caches/ava/screens`
/// - Linux：`$XDG_CACHE_HOME/ava/screens`，缺省 `~/.cache/ava/screens`
pub fn screens_dir() -> PathBuf {
    let root = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home_dir)
    } else if cfg!(target_os = "macos") {
        home_dir().join("Library").join("Caches")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".cache"))
    };
    root.join("ava").join("screens")
}

/// 用户主目录（跨平台）。
fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 生成底层 `computer` 原子工具（截图落盘到系统缓存目录 `ava/screens/`）。
///
/// `system_input_gate` 为系统输入开关查询（设置页 `system_input_enabled`）：
/// 返回 false 时键鼠类 action 直接返回结构化错误，截图/等待不受限（ADR-002）。
/// 系统路径键鼠注入前先等用户输入静默（ADR-006），避免与用户实时操作争抢。
///
/// `consent_gate` 为每应用授权查询（ADR-003/008 D6）：后台输入路由（键鼠 action
/// 携带 app_id/window_title）命中 deny 时短路；未注入时后台路由不做每应用判定，
/// 仅靠工具级 `requires_approval` 审批卡兜底。
///
/// `access_hook` 为窗口访问回调（ADR-008 D7 / ADR-015 D4）：窗口定向操作成功后
/// 上报命中窗口，供业务层订阅实时预览；未注入时工具行为不变。
pub fn computer_tools(
    system_input_gate: SystemInputGate,
    consent_gate: Option<AppConsentGate>,
    access_hook: Option<WindowAccessHook>,
) -> Vec<Arc<dyn AgentTool>> {
    // 仅暴露原子工具；`computer_use` 依赖会话级 SubAgentHost，由业务层单独装配。
    let mut tool = ComputerTool::new(screens_dir())
        .with_system_input_gate(system_input_gate)
        .with_input_gap(InputGap::new());
    if let Some(gate) = consent_gate {
        tool = tool.with_consent_gate(gate);
    }
    if let Some(hook) = access_hook {
        tool = tool.with_access_hook(hook);
    }
    vec![Arc::new(tool)]
}

/// 生成语义化桌面操作工具（`ListApps` 应用发现 + `UiSnapshot` 观测 + `UiAction` 操作）。
///
/// `consent_gate` 为每应用授权查询（ADR-003）：`UiAction` 命中 deny 时短路，
/// `UiSnapshot` 以 `app_id` 定向时同样校验；`desktop` 目标无单一归属应用，不校验。
///
/// `UiSnapshot`/`UiAction` 共享同一 [`ui_state::UiState`]（ref 登记表），保证
/// `UiSnapshot` 登记的 ref 能被 `UiAction` 重解析。Windows 后端为 UIA；macOS
/// 后端为 AX（ADR-008，M2/M3 已接入）。装配点无需 `#[cfg]` 差异。
#[cfg(any(windows, target_os = "macos"))]
pub fn ui_tools(consent_gate: AppConsentGate) -> Vec<Arc<dyn AgentTool>> {
    #[cfg(windows)]
    {
        let state = Arc::new(ui_state::UiState::new());
        vec![
            Arc::new(ListAppsTool::new()),
            Arc::new(
                UiSnapshotTool::new(Arc::clone(&state))
                    .with_consent_gate(Arc::clone(&consent_gate)),
            ),
            Arc::new(UiActionTool::new(state).with_consent_gate(consent_gate)),
        ]
    }
    #[cfg(target_os = "macos")]
    {
        let state = Arc::new(ui_state::UiState::new());
        vec![
            Arc::new(ListAppsTool::new()),
            Arc::new(
                UiSnapshotTool::new(Arc::clone(&state))
                    .with_consent_gate(Arc::clone(&consent_gate)),
            ),
            Arc::new(UiActionTool::new(state).with_consent_gate(consent_gate)),
        ]
    }
}

/// 非 Windows/macOS 平台无语义化桌面操作能力，返回空列表。
#[cfg(not(any(windows, target_os = "macos")))]
pub fn ui_tools(consent_gate: AppConsentGate) -> Vec<Arc<dyn AgentTool>> {
    let _ = consent_gate;
    Vec::new()
}

/// `app_id` → 应用授权身份（`app_key` + exe 路径）。
///
/// 供业务层做审批免批判定与「总是允许此应用」落盘（ADR-003 D7/D8）。
/// 无语义发现能力的平台恒返回 `None`。
#[cfg(any(windows, target_os = "macos"))]
pub fn resolve_app_identity(app_id: &str) -> Option<AppIdentity> {
    app_discovery::resolve_app_identity(app_id)
}

/// 非 Windows/macOS 平台无语义发现能力，恒返回 `None`。
#[cfg(not(any(windows, target_os = "macos")))]
pub fn resolve_app_identity(app_id: &str) -> Option<AppIdentity> {
    let _ = app_id;
    None
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
