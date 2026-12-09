//! 上下文压缩（compaction）— 运行时内置模块。
//!
//! 从 ava-server 下沉的压缩策略（对齐 dsh compaction / onion 的「内核写死边界 +
//! 外部监听」架构）。本模块是纯策略 + 端口化实现：
//! - 纯函数子模块：[`tokens`] / [`prompt`] / [`prune`] / [`reactive`] /
//!   [`reinject`] / [`fold_selection`]
//! - 状态机：[`strategy`] 的 `CompactionStrategy`（经 `transform_context` 端口接线）
//! - 摘要端口：[`Compactor`] / [`summarizer`] 的 `ProviderSummarizer`
//! - 落盘接线：[`wiring`]
//!
//! 边界状态模型：边界 `{ summary, index }` 之上的请求视图 = `[摘要 user] +
//! messages[index..]`，持久上下文全史不动（整段压缩破坏持久状态，而
//! `transform_context` 是请求视图变换——runner 克隆上下文传入，持久不动）。

pub mod fold_selection;
pub mod prompt;
pub mod prune;
pub mod reactive;
pub mod reinject;
pub mod strategy;
pub mod summarizer;
pub mod tokens;
pub mod window;
pub mod wiring;

pub use prompt::format_compact_summary;
pub use prompt::get_compact_instruction;
pub use prompt::get_compact_user_summary_message;
pub use prompt::handoff_message;
pub use reactive::{WindowOverrideRecord, is_prompt_too_long_error, parse_input_limit_from_error};
pub use reinject::{
    collect_reinject, reinject_message_text, ReinjectAttachment, ReinjectFile,
    POST_COMPACT_MAX_FILES_TO_RESTORE, POST_COMPACT_TOKEN_BUDGET,
};
pub use fold_selection::{pinned_user_text, retain_window_tokens, select_fold_range};
pub use strategy::{
    Boundary, BoundaryKind, CompactionConfig, CompactionEmitter, CompactionEvent, CompactionOutcome,
    CompactionState, CompactionStrategy, ContextUsage, TokenMeasurement,
};
pub use strategy::{MeasureFn, MeterEvent, SurfacePersistFn};
pub use summarizer::{ProviderSummarizer, StubSummarizer};
pub use wiring::{
    append_compaction_bracket, append_compaction_notice, append_compaction_outcome_notice,
    append_context_switch_notice, persist_to_transcript,
};
pub use wiring::surface_persist_to_transcript;
pub use window::{
    DEFAULT_CONTEXT_WINDOW, WindowRegistration, WindowResolution, WindowResolver, WindowSource,
    static_resolver, StaticWindowResolver, RequestContextRecord,
};
pub use tokens::{
    approx_message_tokens, approx_messages_tokens, auto_compact_threshold_for_window,
    context_display_window, context_used_percent, effective_input_window, effective_threshold,
    estimate_overhead, get_auto_compact_threshold, get_context_window, resolve_input_window,
    AUTOCOMPACT_BUFFER_TOKENS, IMAGE_TOKEN_ESTIMATE, MANUAL_COMPACT_BUFFER_TOKENS,
    SUMMARY_HEADROOM_TOKENS, SUMMARY_OUTPUT_TOKENS, SUMMARY_REQUEST_SAFETY_TOKENS,
};

use std::sync::Arc;

use crate::hooks::ConvertToLlm;
use crate::message::AgentMessage;
use ava_providers::ToolDefinition;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

/// 压缩辅助调用的原请求上下文快照。
///
/// 压缩调用重放路由请求的 system + tools + 影子区间消息（同源 `convert` 产物），
/// 使其成为上次路由请求的真前缀以命中 provider KV cache（对齐 dsh
/// compaction-basic/summarizer 的前缀复用设计）；压缩指令作为末尾 user 消息追加。
/// `start_run` 装配后随 `set_overhead_tokens` 一并刷新（工具面按 run 收敛）。
#[derive(Clone)]
pub struct CompactionRequestContext {
    /// 路由请求的 system prompt。
    pub system: Option<String>,
    /// 路由请求的工具定义（保持前缀一致；禁工具由指令约束，响应非文本即失败）。
    pub tools: Vec<ToolDefinition>,
    /// 与路由请求同源的 `convert_to_llm`（逐消息映射，保证消息形态一致）。
    pub convert: ConvertToLlm,
}

/// 摘要压缩端口。
///
/// partial 切分逻辑归管线（`UpTo` 切分是纯函数），端口只留全量摘要——端口面
/// 更小，行为等价。失败（Provider 错误 / 空 content）返回 `None`。
pub trait Compactor: Send + Sync {
    /// 对消息历史生成摘要文本；`None` 表示压缩失败。
    ///
    /// `ctx` 提供路由请求快照（system/tools/convert），供实现方构造前缀复用
    /// 的辅助调用；测试桩可忽略。
    fn compact(
        &self,
        messages: &[AgentMessage],
        ctx: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>>;
}

/// 压缩结果落盘 payload（serde_json 序列化进 transcript notice text；kind = "compacted"）。
///
/// 边界状态（摘要 + 序数）只存在于策略内存，若不落盘，进程重启/会话恢复后边界
/// 丢失 → 请求视图退回全史 → 上下文超限复现，且摘要（一次真实模型调用产物）白丢。
/// 落盘是正确性要求，非观测增强（设计 §4.5）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedCompaction {
    /// 摘要全文——重建边界的必需材料。
    pub summary: String,
    /// 边界序数：被折叠的内存消息前缀长度。
    pub boundary: usize,
    /// 边界末端消息文本指纹（前缀 256 字符；恢复校验，防序数跨形态错位）。
    pub boundary_tail: String,
    /// 压缩来源："auto" | "manual"。
    pub source: Arc<str>,
    /// 会话累计压缩次数（幂等/观测）。
    pub compaction_count: u32,
    /// 压缩前估算（观测）。
    pub pre_tokens: u32,
    /// 压缩后估算（观测）。
    pub post_tokens: u32,
    /// RFC3339 时间戳（观测）。
    pub compacted_at: String,
    /// 本次折叠的消息条数（观测，cc messagesSummarized）。
    #[serde(default)]
    pub messages_summarized: usize,
    /// 压缩后重注入附件（文件/plan 当前内容随 payload 落盘；不拼入 summary 文本，
    /// 避免污染摘要与「压缩后 token」观感）。旧 payload 缺省 `None`。
    #[serde(default)]
    pub reinject: Option<ReinjectAttachment>,
}

/// 整窗切换落盘 payload（transcript notice `kind="new_context"`，设计 §5.3）。
///
/// 隐藏审计记录：前端不渲染（无时间线分隔线——对模型而言 NewContext 只是
/// 管理自身上下文的工具，UI 表达即工具卡片）；落盘唯一职责是重启边界恢复。
/// 与 [`PersistedCompaction`] 同为边界恢复的必需材料：落盘载体、指纹校验、
/// 「宁可多耗 token 不可丢上下文」回退语义全部同构；恢复读侧按血缘序
/// （末条 notice，`compacted` / `new_context` 两者最新者胜）分流重建。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedContextSwitch {
    /// 模型自撰交接笔记原文（六段结构）。
    pub note: String,
    /// 下窗优先重开的文件工作集（去重保序，≤9）。
    pub files: Vec<String>,
    /// 提交时 context.messages.len()（全史一次折尽，含触发调用的工具往返）。
    pub boundary: usize,
    /// 边界末端消息文本指纹（前缀 256 字符；恢复校验同压缩边界）。
    pub boundary_tail: String,
    /// 切换后视图估算（观测 + 前端占比回填）。
    pub post_tokens: u32,
    /// RFC3339 时间戳（观测）。
    pub switched_at: String,
}

/// 整窗切换交接物（NewContext 工具受理产物，设计 §5.3）：模型自撰的交接
/// 笔记 + 下窗优先重开的文件工作集。提交时渲染为 `handoff_message` 成为
/// `Boundary` 的 summary（kind = Handoff），作为新窗口的唯一携带物。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    /// 结构化交接笔记（六段：Intent & Corrections / Context / Completed
    /// Work / Active Work / Language / Next）。
    pub note: String,
    /// 下窗优先重开的文件（去重保序，≤9）。
    pub files: Vec<String>,
}

/// 落盘回调：压缩成功（边界更新落定）必触发，失败/取消不触发（设计 §4.5）。
/// 返回 notice uuid 供 `CompactionEvent::Summary` 同源携带（live 分隔线 /
/// 重读投影对键，设计 §6.5）。
///
/// M10 注入 `move |p| append_compaction_notice(session, p)`（落盘单写点，
/// 广播职责移交事件流）；M8 测试用收集器断言 payload。
pub type PersistFn = Arc<dyn Fn(&PersistedCompaction) -> String + Send + Sync>;

/// 压缩 metrics 端口（阶段 C2 下沉）：摘要器调用模型失败 / 用量需记录到
/// 观测后端。harness 不依赖 ava-telemetry，经此闭包端口注入宿主实现
/// （ava-server 以 `ava_telemetry::metrics::record_*` 接驳）。
#[derive(Clone, Default)]
pub struct MetricsSink {
    /// 压缩器调用失败计数（`record_error("compaction_provider_error")` 对应）。
    pub error: Option<MetricsErrorFn>,
    /// 压缩 LLM 用量记录（`record_llm_usage` 对应）。
    pub llm_usage: Option<MetricsUsageFn>,
}

/// 压缩器失败计数闭包端口。
pub type MetricsErrorFn = Arc<dyn Fn(&str) + Send + Sync>;
/// 压缩 LLM 用量记录闭包端口（input/output/cache/cost/latency_ms/model/provider）。
pub type MetricsUsageFn =
    Arc<dyn Fn(u64, u64, u64, f64, u64, &str, &str) + Send + Sync>;

impl MetricsSink {
    pub fn record_error(&self, name: &str) {
        if let Some(f) = &self.error {
            (f)(name);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_llm_usage(
        &self,
        input: u64,
        output: u64,
        cache: u64,
        cost: f64,
        latency_ms: u64,
        model: &str,
        provider: &str,
    ) {
        if let Some(f) = &self.llm_usage {
            (f)(input, output, cache, cost, latency_ms, model, provider);
        }
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
