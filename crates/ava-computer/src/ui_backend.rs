//! 语义化桌面操作的后端门面：共享执行原语 + 按平台转发。
//!
//! - `run_blocking`：一次性专用线程 + oneshot 回传 + 统一超时，实现在
//!   [`crate::blocking`]（app_discovery 窗口枚举亦共用）；
//! - [`click_at_point`] / [`scroll_at_point`]：enigo 坐标兜底（坐标来自已解析元素的
//!   bbox 中心，非盲猜）；
//! - `snapshot` / `action`：转发到平台后端 —— Windows [`crate::uia_worker`]（UIA），
//!   macOS `ax_worker`（AX，Phase 2 接入）。

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Mouse};

#[cfg(windows)]
pub(crate) use crate::blocking::run_blocking;

/// 快照目标（平台无关，由工具层解析参数后传入后端）。
pub(crate) enum SnapshotTarget {
    /// 桌面全部可见顶层窗口。
    Desktop,
    /// 按窗口标题子串定位单窗口。
    WindowTitle(String),
    /// 按 `app_id`（[`crate::app_discovery`] 派生）定位应用，覆盖其全部窗口。
    AppId(String),
}

/// 快照结果（平台无关结构，由工具层统一序列化为输出 JSON）。
pub(crate) struct SnapshotOutput {
    /// 缩进表层级的快照行（`ref={n} {type} '{name}'…`），空 = 无可见元素。
    pub lines: Vec<String>,
    /// 元素预算耗尽截断。
    pub truncated: bool,
    /// 本次快照 ID（ADR-009 D2）：旧快照的 ref 在下次快照后立即失效。
    pub snapshot_id: String,
    /// 平台特定提示（Windows：UIPI 空树提示；`lines` 为空时必须为 Some）。
    pub note: Option<String>,
}

/// 语义动作执行结果（平台无关）：pattern 名、解析途径、状态验证结论与提示。
pub(crate) struct ActionOutcome {
    /// 实际使用的 UIA pattern（如 `Invoke`、`MouseClick`）。
    pub pattern: String,
    /// 解析途径：`pattern` 或 `enigo-fallback`。
    pub resolved: String,
    /// 动作后是否做了状态校验且通过（P2-1）。`false` 时模型须重新快照确认。
    pub verified: bool,
    /// `verified=false` 时引导模型确认界面状态的提示。
    pub note: Option<String>,
}

/// enigo 坐标点击兜底（坐标来自已解析元素 bbox 中心，非盲猜）。
pub(crate) fn click_at_point(x: i32, y: i32) -> Result<(), String> {
    let mut enigo = Enigo::new(&crate::desktop_activity::enigo_settings())
        .map_err(|e| format!("Failed to initialize Enigo: {e}"))?;
    enigo
        .move_mouse(x, y, Coordinate::Abs)
        .map_err(|e| e.to_string())?;
    enigo
        .button(Button::Left, Direction::Click)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// enigo 滚轮兜底（坐标来自已解析元素 bbox 中心，非盲猜）。
pub(crate) fn scroll_at_point(x: i32, y: i32, up: bool) -> Result<(), String> {
    let mut enigo = Enigo::new(&crate::desktop_activity::enigo_settings())
        .map_err(|e| format!("Failed to initialize Enigo: {e}"))?;
    enigo
        .move_mouse(x, y, Coordinate::Abs)
        .map_err(|e| e.to_string())?;
    let amount: i32 = if up { 3 } else { -3 };
    enigo
        .scroll(amount, Axis::Vertical)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Windows 后端转发（UIA）。
#[cfg(windows)]
pub(crate) use crate::uia_worker::{action, snapshot};

/// macOS 后端转发（AX，ADR-008）：snapshot 与 action 均已接入。
#[cfg(target_os = "macos")]
pub(crate) use crate::ax_worker::{action, snapshot};
