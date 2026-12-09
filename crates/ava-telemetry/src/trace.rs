//! 会话 trace 锚点 —「一会话一 trace」的上下文传播原语。
//!
//! tracing 的 span 上下文不跨 `tokio::spawn`：引擎 / 服务端多层 spawn 后，子任务里
//! 创建的 span 会成为新 trace 的根（一 turn 一 trace）。本模块提供
//! [SessionTraceAnchor]：会话创建时捕获锚点 span 的 [SpanContext]（`Clone`，
//! 可存入 `QueryConfig` / 会话运行时跨任务传递），任务侧对**尚未启动**的子 span
//! 调用 [SessionTraceAnchor::set_parent_of] 注入父上下文，使会话内全部 span
//! 共享同一 `trace_id`。
//!
//! 版本语义（tracing-opentelemetry 0.33，依据源码核实）：
//! - `set_parent` 仅在 span 处于 `Builder` 态（创建后、首次激活前）生效；span 一旦
//!   启动（`on_enter` 或 `context()`）即返回 `AlreadyStarted`，父上下文不可再改；
//! - `#[tracing::instrument]` 的 span 在首次 poll 时创建并立即 enter 启动——因此
//!   **不能**在其函数体内补挂父上下文；必须在 spawn 任务体内手工创建 span、
//!   `set_parent_of` 注入后再 `.instrument(span)` 驱动（instrument 在每次 poll
//!   进入 span，等价原语义且无跨 await 泄漏）；
//! - `span.context()` 会顺带启动尚未启动的 span（Builder → Context），故锚点捕获
//!   必须发生在注入之后（先 `set_parent_of` 再取 context 才能拿到正确 trace）。
//! - no-op 降级（未配置 OTLP）：捕获得到无效 `SpanContext`，`set_parent_of` 自动
//!   跳过，行为与未接遥测一致，开销可忽略。

use opentelemetry::trace::{SpanContext, TraceContextExt};
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// 会话 trace 锚点：持有锚点 span 的 [SpanContext]，跨任务注入 parent。
///
/// Clone 语义（轻量：trace/span id + flags）克隆进引擎 config / spawn
/// 任务 / 会话运行时。
#[derive(Debug, Clone)]
pub struct SessionTraceAnchor(SpanContext);

impl SessionTraceAnchor {
    /// 在当前 span 上下文中捕获锚点。
    ///
    /// 会话创建端点内调用：锚点即 `session.create` span（其父为 HTTP server span），
    /// 会话 trace 根自然贯通到 HTTP 入口，无需额外根 span。
    pub fn capture_current() -> Self {
        Self::from_span(&tracing::Span::current())
    }

    /// 从给定 tracing span 提取 `SpanContext`（span 尚未启动时会被启动）。
    pub fn from_span(span: &tracing::Span) -> Self {
        let cx = span.context();
        let sc = if cx.has_active_span() {
            cx.span().span_context().clone()
        } else {
            SpanContext::empty_context()
        };
        Self(sc)
    }

    /// 新建独立锚点 span（`ava.session`）：进程重启恢复 / 团队成员会话等
    /// 无创建端点上下文的场景。
    ///
    /// 显式置空父上下文使其成为 trace 根（恢复可能发生在任一 HTTP 请求上下文内，
    /// 不置空会错误继承该请求的 trace）；span 启动后立即结束（duration≈0），
    /// 仅保留 `SpanContext` 供后续注入。
    pub fn new_root(session_id: &str) -> Self {
        let span = tracing::info_span!(
            "ava.session",
            session_id = %session_id,
            "ava.session.restored" = true,
        );
        // span 尚处 Builder 态，set_parent 生效；空 Context = 无父 = 独立 trace 根。
        let _ = span.set_parent(opentelemetry::Context::new());
        Self::from_span(&span)
    }

    /// 锚点是否有效（no-op 降级 / 无创建上下文时为无效 `SpanContext`，注入自动跳过）。
    pub fn is_valid(&self) -> bool {
        self.0.is_valid()
    }

    /// 把指定 span 挂到锚点之下。
    ///
    /// `span` 必须尚未启动（手工创建后、首个 poll / `context()` 前）：
    /// instrument 创建的 span 在首次 poll enter 时即启动，无法事后补挂。
    /// 锚点无效时为 no-op（与未接遥测行为一致）。
    pub fn set_parent_of(&self, span: &tracing::Span) {
        if self.0.is_valid() {
            let _ = span.set_parent(self.parent_context());
        }
    }

    /// 以锚点为父重建 OTel 上下文（`with_remote_span_context`，跨任务等价
    /// 跨进程传播语义），供 `set_parent` 使用。
    fn parent_context(&self) -> opentelemetry::Context {
        opentelemetry::Context::new().with_remote_span_context(self.0.clone())
    }
}

#[cfg(test)]
#[path = "trace_tests.rs"]
mod tests;
