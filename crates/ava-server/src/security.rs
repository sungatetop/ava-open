//! 安全加固：Origin 门禁（借鉴 OpenWorker `server/app.py`）与 WS 限流。

use regex::Regex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 追加 Origin 白名单的环境变量（逗号分隔精确 Origin，如 `chrome-extension://<id>`）。
const EXTRA_ORIGINS_ENV: &str = "AVA_EXTRA_ALLOWED_ORIGINS";

/// 解析追加白名单：逗号分隔、trim、去空。
fn parse_extra_origins(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// 进程内缓存的追加白名单（首次访问时读取环境变量）。
fn extra_origins() -> &'static [String] {
    static EXTRA: OnceLock<Vec<String>> = OnceLock::new();
    EXTRA.get_or_init(|| {
        std::env::var(EXTRA_ORIGINS_ENV)
            .map(|raw| parse_extra_origins(&raw))
            .unwrap_or_default()
    })
}

/// 允许的浏览器 Origin：桌面 Webview 与本地开发来源，外加
/// `AVA_EXTRA_ALLOWED_ORIGINS` 注入的精确来源（浏览器扩展 Side Panel 直连）。
/// 无 Origin 头（非浏览器：curl / 原生客户端 / 测试 / server-to-server）放行。
pub fn origin_allowed(origin: Option<&str>) -> bool {
    origin_allowed_with(origin, extra_origins())
}

/// 纯函数判定：内置正则 + 追加精确列表（便于测试注入）。
fn origin_allowed_with(origin: Option<&str>, extra: &[String]) -> bool {
    let Some(origin) = origin else {
        return true; // 非浏览器请求
    };
    let origin = origin.trim();
    if origin.is_empty() {
        return true;
    }
    // tauri://localhost、http(s)://localhost[:port]、http(s)://127.0.0.1[:port]、http(s)://tauri.localhost
    let re = Regex::new(
        r"^(tauri://localhost|https?://(localhost|127\.0\.0\.1|tauri\.localhost)(:\d+)?)$",
    )
    .unwrap_or_else(|_| Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if re.is_match(origin) {
        return true;
    }
    extra.iter().any(|allowed| allowed == origin)
}

/// WS/请求载荷上限（借鉴 OpenWorker `_WS_MAX_FRAME_BYTES` 等）。
pub const WS_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
pub const WS_RATE_LIMIT_COUNT: u32 = 30; // 每窗口最大帧数
pub const WS_RATE_LIMIT_WINDOW_SECONDS: u64 = 10; // 窗口（秒）
pub const MAX_MESSAGE_TEXT_CHARS: usize = 200_000; // 消息文本上限
pub const MAX_ATTACHMENTS_BYTES: usize = 15_000_000; // 附件字节上限（留出 JSON 开销余量）

/// 每连接滑动窗口速率限制器。
pub struct RateLimiter {
    timestamps: Mutex<Vec<Instant>>,
    max_count: u32,
    window: Duration,
}

impl RateLimiter {
    pub fn new(max_count: u32, window: Duration) -> Self {
        Self {
            timestamps: Mutex::new(Vec::new()),
            max_count,
            window,
        }
    }

    /// 记录一次事件；超限返回 false。
    pub fn allow(&self) -> bool {
        let now = Instant::now();
        let mut ts = self
            .timestamps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ts.retain(|t| now.duration_since(*t) < self.window);
        if ts.len() as u32 >= self.max_count {
            return false;
        }
        ts.push(now);
        true
    }
}

/// 全局字节计数器（供帧上限检查）。
#[derive(Default)]
pub struct ByteCounter(AtomicU64);

impl ByteCounter {
    pub fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub fn record(&self, n: usize) {
        self.0.fetch_add(n as u64, Ordering::Relaxed);
    }

    pub fn total(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// 校验一条消息的文本与附件字节上限。
pub fn validate_message_payload(text: &str, attachments_bytes: usize) -> Result<(), String> {
    if text.chars().count() > MAX_MESSAGE_TEXT_CHARS {
        return Err(format!("消息文本超过上限 {MAX_MESSAGE_TEXT_CHARS} 字符"));
    }
    if attachments_bytes > MAX_ATTACHMENTS_BYTES {
        return Err(format!("附件超过上限 {MAX_ATTACHMENTS_BYTES} 字节"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "security_tests.rs"]
mod tests;
