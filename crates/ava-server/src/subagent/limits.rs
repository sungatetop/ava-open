//! 子代理配额（P1-5）：并发上限与 spawn 深度可配置。
//!
//! 配额经 `AssemblyDeps.subagent_limits` 注入装配与宿主两条消费路径；
//! 环境变量覆盖沿用 `AVA_MEMORY_INJECTION_MAX_ENTRIES` 模式（env 优先、
//! 未设/解析失败回退默认值）。

use std::time::Duration;

/// 默认并发子代理上限（`AVA_MAX_CONCURRENT_SUBAGENTS` 可覆盖）。
pub const MAX_CONCURRENT_SUBAGENTS: u32 = 8;
/// 默认 spawn 深度上限（根为 0，嵌套一层 +1；`AVA_MAX_SPAWN_DEPTH` 可覆盖）。
pub const MAX_SPAWN_DEPTH: u32 = 3;

/// 子代理配额（`AssemblyDeps` 携带；`Copy` 快照随深拷贝转发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubAgentLimits {
    /// 并发子代理上限。
    pub max_concurrent: u32,
    /// spawn 深度上限（根为 0）。
    pub max_spawn_depth: u32,
}

impl Default for SubAgentLimits {
    fn default() -> Self {
        Self {
            max_concurrent: MAX_CONCURRENT_SUBAGENTS,
            max_spawn_depth: MAX_SPAWN_DEPTH,
        }
    }
}

impl SubAgentLimits {
    /// 环境变量覆盖：`AVA_MAX_CONCURRENT_SUBAGENTS` / `AVA_MAX_SPAWN_DEPTH`。
    pub fn from_env() -> Self {
        fn parse(key: &str, default: u32) -> u32 {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(default)
        }
        Self {
            max_concurrent: parse("AVA_MAX_CONCURRENT_SUBAGENTS", MAX_CONCURRENT_SUBAGENTS),
            max_spawn_depth: parse("AVA_MAX_SPAWN_DEPTH", MAX_SPAWN_DEPTH),
        }
    }
}

/// 后台子代理审批超时（P2-3 deny-after-timeout）：`AVA_SUBAGENT_APPROVAL_TIMEOUT_SECS`
/// （秒）。`0` / 未设 / 解析失败 = 无超时（跟随主会话行为，无限等待用户响应）。
/// 本模块为私有 mod，经 `super` 以 `pub use` 导出。
pub fn approval_timeout_from_env() -> Option<Duration> {
    match std::env::var("AVA_SUBAGENT_APPROVAL_TIMEOUT_SECS") {
        Ok(v) => v
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|secs| *secs > 0)
            .map(Duration::from_secs),
        Err(_) => None,
    }
}

/// 团队协作工具装配开关（P2-1）：`AVA_TEAM_TOOLS`（`1`/`true` 大小写不敏感）。
/// 未设/其他值 = 关闭（默认，装配面不含 Teammate/TeamStatus/SendMessage/Inbox）。
pub fn team_tools_enabled_from_env() -> bool {
    match std::env::var("AVA_TEAM_TOOLS") {
        Ok(v) => {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true")
        }
        Err(_) => false,
    }
}

#[cfg(test)]
#[path = "limits_tests.rs"]
mod tests;
