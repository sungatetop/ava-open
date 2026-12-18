//! 语义化桌面操作共享执行原语：一次性专用线程 + oneshot 回传 + 统一超时。
//!
//! UIA（Windows）/AX（macOS）后端与 `app_discovery` 的窗口枚举共用：平台 API
//! 为同步跨进程/系统调用，目标忙时会阻塞调用线程，故在专用线程内即用即弃，
//! 纯数据结果经 oneshot 回传，外层统一超时。
//!
//! 自 `ui_backend` 抽出（macOS AX 后端 M1）：`app_discovery` 为跨平台模块，
//! 不能依赖 windows-only 的 `ui_backend`。

use std::time::Duration;

/// 单次语义操作的统一超时。
pub(crate) const SEMANTIC_OP_TIMEOUT: Duration = Duration::from_secs(10);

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
    match tokio::time::timeout(SEMANTIC_OP_TIMEOUT, rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("semantic worker thread panicked".to_string()),
        Err(_) => Err(format!(
            "semantic call timed out after {}s; the target window may be busy. Retry, or fall back to the `computer` tool.",
            SEMANTIC_OP_TIMEOUT.as_secs()
        )),
    }
}

#[cfg(test)]
#[path = "blocking_tests.rs"]
mod tests;
