//! `ava-telemetry` — 针对 ava-server 及智能体运行的统一可观测性 crate。
//!
//! 提供三大信号（traces / metrics / logs）的统一采集：
//! - **唯一埋点入口**：业务代码只用 `tracing` 埋点，本 crate 在 `init()` 装配时
//!   通过 `tracing-opentelemetry` / `opentelemetry-appender-tracing` 桥接到
//!   OpenTelemetry SDK，避免业务层直接依赖 OTel API。
//! - **零侵入降级**：未配置 `AVA_OTLP_ENDPOINT` 时，不创建任何 exporter，仅保留
//!   本地 `fmt` 日志层 + no-op provider，开销可忽略，不影响现有功能。
//! - **范围**：仅限 `ava-server` 进程及其承载的智能体运行（引擎 turn、LLM 调用、
//!   工具调用、subagent/team 协作）；前端与浏览器边车不在范围内。
//!
//! 对外主要 API：
//! - [`init`]：装配 subscriber，返回 [`TelemetryGuard`]（进程退出时 flush/shutdown）。
//! - [`apply_config`]：免重启热更新遥测配置（设置页保存后调用）。
//! - [`Config`]：初始化配置（service.name / OTLP 端点 / 采样率 / 开关）。
//! - [`metrics`]：预定义指标（token、延迟、工具调用等）。
//! - [SessionTraceAnchor]：会话 trace 锚点（一会话一 trace 的上下文传播原语）。

pub mod config;
pub mod init;
pub mod metrics;
pub mod reload;
pub mod trace;

pub use config::{Config, TelemetryFileConfig};
pub use init::{TelemetryGuard, init};
pub use reload::apply_config;
pub use trace::SessionTraceAnchor;
