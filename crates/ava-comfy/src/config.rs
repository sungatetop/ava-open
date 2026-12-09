//! 连接配置（ComfyUI 实例地址 / token / 轮询参数）。

use std::time::Duration;

/// ComfyUI 实例连接配置。
#[derive(Debug, Clone)]
pub struct ComfyConfig {
    /// 实例根地址（如 `http://127.0.0.1:8188`），末尾 `/` 已去除。
    pub base_url: String,
    /// 远程反代场景的 Bearer token；本地实例通常为 [`None`]。
    pub token: Option<String>,
    /// 执行轮询间隔，默认 1s。
    pub poll_interval: Duration,
    /// 执行轮询超时，默认 15 分钟（重型视频工作流可调大）。
    pub execution_timeout: Duration,
}

impl ComfyConfig {
    /// 以实例根地址创建配置（默认轮询参数）。
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: None,
            poll_interval: Duration::from_secs(1),
            execution_timeout: Duration::from_secs(15 * 60),
        }
    }

    /// 设置 Bearer token（远程反代鉴权场景）。
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// 覆盖执行轮询间隔。
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// 覆盖执行轮询超时。
    pub fn with_execution_timeout(mut self, timeout: Duration) -> Self {
        self.execution_timeout = timeout;
        self
    }
}

impl Default for ComfyConfig {
    fn default() -> Self {
        Self::new("http://127.0.0.1:8188")
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
