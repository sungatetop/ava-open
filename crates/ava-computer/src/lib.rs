//! Computer Use 工具集：桌面自动化（屏幕截图 + 键鼠控制 + UIA 语义操作 + 委派子智能体）。
//!
//! - [`computer`](ComputerTool)：底层原子工具，直接截屏 / 控制鼠标键盘。
//! - [`UiSnapshot`] / [`UiAction`]（Windows）：UIA 语义化观测与操作（快照读树、按 ref 执行 pattern 动作）。
//! - [`computer_use`](ComputerUseTool)：高层委派工具，将复杂桌面任务委派给专用子智能体。

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use ava_harness::tool::{AgentTool, AgentToolResult};
use ava_providers::types::ContentBlock;

pub use computer_tool::ComputerTool;
pub use computer_use_tool::ComputerUseTool;
#[cfg(windows)]
pub use ui_action_tool::UiActionTool;
#[cfg(windows)]
pub use ui_snapshot_tool::UiSnapshotTool;

mod computer_tool;
mod computer_use_tool;
#[cfg(windows)]
mod ui_action_tool;
#[cfg(windows)]
mod ui_backend;
#[cfg(windows)]
mod ui_snapshot_tool;
#[cfg(windows)]
mod ui_state;
#[cfg(windows)]
mod uia_worker;

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
pub(crate) fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text: value.to_string() }],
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
pub fn computer_tools() -> Vec<Arc<dyn AgentTool>> {
    // 仅暴露原子工具；`computer_use` 依赖会话级 SubAgentHost，由业务层单独装配。
    vec![Arc::new(ComputerTool::new(screens_dir()))]
}

/// 生成语义化桌面操作工具（`UiSnapshot` 观测 + `UiAction` 操作）。
///
/// 两工具共享同一 [`ui_state::UiState`]（ref 登记表），保证 `UiSnapshot`
/// 登记的 ref 能被 `UiAction` 重解析。Windows 后端为 UIA；macOS 待 Phase 2
/// 接入 AX 后端后返回同构工具，当前返回空列表（工具不注册）。装配点无需
/// `#[cfg]` 差异。
#[cfg(any(windows, target_os = "macos"))]
pub fn ui_tools() -> Vec<Arc<dyn AgentTool>> {
    #[cfg(windows)]
    {
        let state = Arc::new(ui_state::UiState::new());
        vec![
            Arc::new(UiSnapshotTool::new(Arc::clone(&state))),
            Arc::new(UiActionTool::new(state)),
        ]
    }
    #[cfg(target_os = "macos")]
    {
        Vec::new()
    }
}

/// 非 Windows/macOS 平台无语义化桌面操作能力，返回空列表。
#[cfg(not(any(windows, target_os = "macos")))]
pub fn ui_tools() -> Vec<Arc<dyn AgentTool>> {
    Vec::new()
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
