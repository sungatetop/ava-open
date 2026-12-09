//! 语义化桌面操作的后端门面：共享执行原语 + 按平台转发。
//!
//! - [`run_blocking`]：一次性专用线程 + oneshot 回传 + 统一超时（UIA/AX 后端共用）；
//! - [`click_at_point`] / [`scroll_at_point`]：enigo 坐标兜底（坐标来自已解析元素的
//!   bbox 中心，非盲猜）；
//! - `snapshot` / `action`：转发到平台后端 —— Windows [`crate::uia_worker`]（UIA），
//!   macOS `ax_worker`（AX，Phase 2 接入）。

use std::time::Duration;

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Mouse, Settings};

/// 单次语义操作的统一超时。
pub(crate) const UIA_TIMEOUT: Duration = Duration::from_secs(10);

/// 在一次性专用线程中执行平台闭包，统一超时。
///
/// UIA/AX 对象均非 `Send` 且调用为同步跨进程 RPC（目标窗口无响应时会阻塞调用
/// 方），闭包在专用线程内即用即弃，纯数据结果经 oneshot 回传，外层统一超时。
pub(crate) async fn run_blocking<T, F>(job: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    match tokio::time::timeout(UIA_TIMEOUT, rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("UIA worker thread panicked".to_string()),
        Err(_) => Err(format!(
            "UIA call timed out after {}s; the target window may be busy. Retry, or fall back to the `computer` tool.",
            UIA_TIMEOUT.as_secs()
        )),
    }
}

/// 快照结果（平台无关结构，由工具层统一序列化为输出 JSON）。
pub(crate) struct SnapshotOutput {
    /// 缩进表层级的快照行（`ref={n} {type} '{name}'…`），空 = 无可见元素。
    pub lines: Vec<String>,
    /// 元素预算耗尽截断。
    pub truncated: bool,
    /// 平台特定提示（Windows：UIPI 空树提示；`lines` 为空时必须为 Some）。
    pub note: Option<String>,
}

/// enigo 坐标点击兜底（坐标来自已解析元素 bbox 中心，非盲猜）。
pub(crate) fn click_at_point(x: i32, y: i32) -> Result<(), String> {
    let mut enigo = Enigo::new(&Settings::default())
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
    let mut enigo = Enigo::new(&Settings::default())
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

/// Windows 后端转发（macOS 后端 Phase 2 接入）。
#[cfg(windows)]
pub(crate) use crate::uia_worker::{action, snapshot};
