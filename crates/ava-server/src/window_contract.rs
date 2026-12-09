//! 窗口契约（重构方案阶段 B，S2「窗口有主」）— 宿主适配层。
//!
//! 窗口解析的**纯逻辑已下沉 harness** `ava_harness::compaction::window`：
//! `WindowResolver` trait + `StaticWindowResolver`（静态能力表 > 默认兜底）+
//! `WindowResolution` / `WindowSource` / `RequestContextRecord` / `WindowRegistration`。
//!
//! 本文件是 ava-server 宿主侧适配，职责收窄为：
//! - 重导出 harness 窗口类型（`WindowSource` / `WindowResolution` /
//!   `RequestContextRecord` / `WindowRegistration`），
//!   保持既有 `crate::window_contract::*` 引用点不变；
//! - `resolve_window(model, explicit)` 保留宿主特有行为：**显式配置与静态能力
//!   表矛盾检测**（差异超 2 倍 tracing warn 留痕，供排查配置漂移），再委托
//!   harness `StaticWindowResolver` 兜底。
//!
//! 显式配置来源（user.db 模型条目能力 `context_window_input`）仍留在宿主，
//! 由调用方注入 `explicit` 参数——与 harness 端口契约一致。

pub use ava_harness::compaction::{
    RequestContextRecord, StaticWindowResolver, WindowRegistration, WindowResolution,
    WindowResolver, WindowSource, DEFAULT_CONTEXT_WINDOW,
};

/// 窗口解析三分：显式配置 > 静态表 > 默认（`Default` 由调用方告警留痕）。
///
/// `explicit` = user.db 模型条目能力 `context_window_input`（总窗口，标称）；
/// `None` 或 0 视为未配置。
pub fn resolve_window(model: &str, explicit: Option<u32>) -> WindowResolution {
    if let Some(window) = explicit.filter(|w| *w > 0) {
        // 显式配置与静态表矛盾检测：不照抄 dsh fail-loud（ava 是产品，显式
        // 优先语义不变），仅 tracing 留痕——两者同时存在且相差超 2 倍时告警，
        // 供排查配置漂移（窗口失真直接扭曲压缩门控时点与占用显示）。
        if let Some((static_input, _)) =
            ava_providers::capabilities::static_context_windows_for(model)
        {
            let (lo, hi) = (window.min(static_input), window.max(static_input));
            if lo > 0 && hi / lo > 2 {
                tracing::warn!(
                    model,
                    explicit = window,
                    static_table = static_input,
                    "显式配置的上下文窗口与静态能力表差异超过 2 倍，门控按显式值运行"
                );
            }
        }
        return WindowResolution {
            window,
            source: WindowSource::Explicit,
        };
    }
    StaticWindowResolver.resolve(model, None)
}

#[cfg(test)]
#[path = "window_contract_tests.rs"]
mod tests;
