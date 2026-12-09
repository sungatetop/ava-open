//! 窗口契约（重构方案阶段 B，S2「窗口有主」）：上下文窗口从「藏在回退链里的
//! 猜测」变成「显式配置 + 登记审计 + 显式告警」的契约。
//!
//! - 解析经 [`WindowResolver`] 端口：显式配置（宿主 DB 模型条目能力，人工或
//!   sync_models 负责）> 静态能力表 > 默认兜底；`Default` 来源必须告警留痕，
//!   绝不静默当命中数字用。harness 内建静态表/默认兜底实现 [`StaticWindowResolver`]；
//!   宿主（ava-server）以 `user.db` 显式配置来源再包一层实现端口。
//! - 登记 [`RequestContextRecord`]：provider/model/解析窗口/来源任一变化时经
//!   `ava-transcript::append_request_context` 持久化（`request_context` notice），
//!   UI 占比分母 / `GetContextRemaining` / 压缩门控读「本会话最近一次登记的窗口」，
//!   换模型瞬间分母跟随切换且可重放审计。

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// 默认上下文窗口兜底（与 compaction/tokens 的 200K 口径一致）。
pub const DEFAULT_CONTEXT_WINDOW: u32 = 200_000;

/// 窗口解析来源（三分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowSource {
    /// 显式配置（宿主 DB 模型条目 `context_window`，人工负责）。
    Explicit,
    /// ava-providers 静态能力表命中。
    StaticTable,
    /// 未命中任何来源——按默认值兜底，必须告警留痕。
    Default,
}

impl WindowSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::StaticTable => "static_table",
            Self::Default => "default",
        }
    }
}

/// 一次窗口解析结果（总窗口口径，标称值；输入侧派生由消费方扣减输出预留）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowResolution {
    pub window: u32,
    pub source: WindowSource,
}

/// `request_context` 登记记录（transcript notice payload 的同构形态；读侧反扫
/// 恢复种子用）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RequestContextRecord {
    pub provider: String,
    pub model: String,
    pub context_window: u32,
    pub source: WindowSource,
}

/// prepare_request 挂点的登记产物（契约记录；`Default` 来源由宿主 tracing 留痕，
/// 不下发前端）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRegistration {
    pub context: RequestContextRecord,
}

/// 窗口解析端口：`explicit` = 宿主显式配置（user.db 模型条目能力
/// `context_window_input`，总窗口，标称）；`None` 或 0 视为未配置。宿主实现
/// 可叠加显式配置来源，harness 内建静态表/默认兜底。
pub trait WindowResolver: Send + Sync {
    fn resolve(&self, model: &str, explicit: Option<u32>) -> WindowResolution;
}

/// 内建解析：静态能力表 > 默认兜底（`Default` 来源由调用方告警留痕）。
/// 宿主（ava-server）在 `explicit` 有值时以显式配置覆盖，再委托本实现兜底。
#[derive(Debug, Default, Clone, Copy)]
pub struct StaticWindowResolver;

impl WindowResolver for StaticWindowResolver {
    fn resolve(&self, model: &str, explicit: Option<u32>) -> WindowResolution {
        if let Some(window) = explicit.filter(|w| *w > 0) {
            return WindowResolution { window, source: WindowSource::Explicit };
        }
        match ava_providers::capabilities::static_context_windows_for(model) {
            Some((input, _)) => WindowResolution { window: input, source: WindowSource::StaticTable },
            None => WindowResolution { window: DEFAULT_CONTEXT_WINDOW, source: WindowSource::Default },
        }
    }
}

/// 默认静态解析的便捷闭包端口（`CompactionStrategy` 未注入 resolver 时的兜底）。
pub fn static_resolver() -> Arc<dyn WindowResolver> {
    Arc::new(StaticWindowResolver)
}

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;
