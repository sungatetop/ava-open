//! input-gap 用户活动检测：系统键鼠注入前等待用户输入静默。
//!
//! AI 注入的点击/键入若与用户实时操作交错，会抢走焦点、把文本打到错误窗口。
//! 派发前读取「距上一次**用户**输入的时刻」，静默 `quiet_ms` 后再注入，最多等
//! `max_wait_ms`，超时返回结构化错误 `USER_ACTIVE` 交由模型决策（ADR-006）；
//! 探测失败时 fail-open 放行（无交互桌面的环境下争抢风险为零）。
//!
//! 探测源不是 `GetLastInputInfo` —— 它对所有输入一视同仁，ava 自身注入会把它
//! 清零（详见 [`crate::desktop_activity`] 与 ADR-014）。

use std::sync::Arc;
use std::time::Duration;

use crate::desktop_activity;

/// 最近输入空闲时长探测：返回距上一次用户输入经过的毫秒数，探测失败为 `None`。
pub type IdleProbe = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

/// 默认静默窗口：用户停手 800ms 才认为可以安全注入。
const DEFAULT_QUIET_MS: u64 = 800;
/// 默认最长等待：持续活跃超过 3s 就放弃本次注入并返回 `USER_ACTIVE`。
const DEFAULT_MAX_WAIT_MS: u64 = 3000;
/// 默认轮询间隔。
const DEFAULT_POLL_MS: u64 = 100;

/// input-gap 检测器（时间参数可注入，便于单测覆盖三分支）。
#[derive(Clone)]
pub struct InputGap {
    quiet_ms: u64,
    max_wait_ms: u64,
    poll_ms: u64,
    probe: IdleProbe,
}

impl InputGap {
    /// 使用平台探测（Windows：Raw Input 监视器，已排除自身注入；其他平台恒 `None` → fail-open）。
    pub fn new() -> Self {
        Self {
            quiet_ms: DEFAULT_QUIET_MS,
            max_wait_ms: DEFAULT_MAX_WAIT_MS,
            poll_ms: DEFAULT_POLL_MS,
            probe: Arc::new(desktop_activity::idle_ms),
        }
    }

    /// 替换空闲探测（单测注入 mock 时钟）。
    pub fn with_probe(mut self, probe: IdleProbe) -> Self {
        self.probe = probe;
        self
    }

    /// 返回底层空闲探测（后台输入路由复用同一探测源做窗口级让路，ADR-008 D5）。
    pub fn idle_probe(&self) -> IdleProbe {
        Arc::clone(&self.probe)
    }

    /// 替换时间参数（单测用小值缩短等待）。
    pub fn with_timings(mut self, quiet_ms: u64, max_wait_ms: u64, poll_ms: u64) -> Self {
        self.quiet_ms = quiet_ms;
        self.max_wait_ms = max_wait_ms;
        self.poll_ms = poll_ms.max(1);
        self
    }

    /// 等到用户输入静默；持续活跃超过 `max_wait_ms` 返回 `USER_ACTIVE` 文案。
    pub async fn wait_for_quiet(&self) -> Result<(), String> {
        let started = std::time::Instant::now();
        loop {
            match (self.probe)() {
                // 探测不到（无交互桌面 / RDP 断开）：fail-open，直接放行。
                None => return Ok(()),
                Some(idle) if idle >= self.quiet_ms => return Ok(()),
                Some(_) => {}
            }
            if started.elapsed() >= Duration::from_millis(self.max_wait_ms) {
                return Err(Self::user_active_message(self.max_wait_ms));
            }
            tokio::time::sleep(Duration::from_millis(self.poll_ms)).await;
        }
    }

    /// 超时文案：告诉模型「用户正在操作」，由它决定重试或询问用户。
    pub fn user_active_message(max_wait_ms: u64) -> String {
        format!(
            "USER_ACTIVE: the user has been using the mouse/keyboard within the last \
             {max_wait_ms}ms, so system input was not injected to avoid fighting the user. \
             Retry this action shortly (after the user pauses), or ask the user to confirm \
             before continuing."
        )
    }
}

impl Default for InputGap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "input_gap_tests.rs"]
mod tests;
