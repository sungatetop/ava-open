//! 压缩接线（设计 `docs/ava-server/design/ava-m10-engine-removal-design.md` §4.7
//! 第 1/4 条与生命周期事件架构设计 §6.5 压缩专项）。
//!
//! 会话级 [`CompactionStrategy`] 的构造与事件桥：
//! - `CompactionEvent` → 领域事件**经统一事件汇发射**（归位主事件流，与 step
//!   边界保序 `step_start → compaction_* → step_end`）；4 项 2/3 态词表
//!   `compaction_start` / `compaction_summary` / `compaction_prune` /
//!   `compaction_end`（failed/cancelled 并入 end.outcome，原因独立成事件违规）；
//!   Start/End bracket 无论 outcome 配对落盘隐藏 notice（fork/seed 切分锚点）；
//!   失败/中止另落盘**可见**终态 notice（`compact_failed` / `compaction_cancelled`，
//!   与 dsh `command/done{error}` 同语义），uuid 随 `compaction_end` 同源下发——
//!   reload 由该 notice 重建分隔线，与 live 就地转终态同键收敛；
//! - persist 回调 = transcript notice（`kind="compacted"`，text = payload JSON，
//!   恢复读侧解析）单写点，返回 uuid 随 `compaction_summary` 事件同源下发
//!   （实时广播由事件流承担，`Notice{compacted}` 广播退役）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ava_harness::transcript::Session;
use tokio_util::sync::CancellationToken;

use ava_harness::compaction::{
    append_compaction_bracket, append_compaction_notice, append_compaction_outcome_notice,
    static_resolver, surface_persist_to_transcript, CompactionConfig, CompactionEmitter,
    CompactionEvent, CompactionOutcome, CompactionStrategy, Compactor, PersistFn,
    PersistedCompaction,
};

use super::event::SessionEvent;
use super::sink::SessionEventEmitter;
use super::SessionBroadcast;

/// 压缩装配材料（构造方注入；M10c 由会话装配产出）。
pub(crate) struct CompactionSetup {
    pub config: CompactionConfig,
    pub summarizer: Arc<dyn Compactor>,
    /// 固定开销估算（system prompt 字节/4 + 工具 schema 字节/4；
    /// `estimate_overhead` 注入，阈值判定基线）。
    pub overhead_tokens: u32,
    /// 工作区根（压缩后重注入的文件路径解析基准）。
    pub ws_root: PathBuf,
}

/// 按会话构造压缩策略（边界跨 run 存活；cancel 为会话级令牌，压缩摘要竞速
/// 取消用——M10c `cancel_run` 接线）。session_id / transcript 先于句柄构造
/// （测试与 M10c 装配路径同序）。
pub(crate) fn build_strategy(
    session_id: &str,
    transcript: Arc<Mutex<Session>>,
    setup: CompactionSetup,
    broadcast: &SessionBroadcast,
    cancel: CancellationToken,
    runtime_context: Option<Arc<ava_harness::SlotProjector>>,
) -> Arc<CompactionStrategy> {
    // 归位统一事件汇（设计 §6.5）：与 RunSinkCtx.emit 同源构造（同一
    // broadcast channel），preStep 同步窗口内发射保序。
    let emit: SessionEventEmitter = {
        let session_id = session_id.to_string();
        let broadcast = Arc::clone(broadcast);
        Arc::new(move |event: &SessionEvent| (broadcast)(&session_id, event))
    };
    let compaction_emit = compaction_emitter(Arc::clone(&transcript), &emit);
    let persist = compaction_persist(Arc::clone(&transcript));
    let strategy = Arc::new(CompactionStrategy::new(
        setup.config,
        setup.summarizer,
        cancel,
        compaction_emit,
        persist,
        setup.overhead_tokens,
        setup.ws_root,
        runtime_context,
        static_resolver(),
    ));
    // surface 事件落盘（F 阶段）：账本变更批持久化到 transcript（观测 = 会话
    // 日志纯投影；恢复路径 replay_meter 重放复原）。
    strategy.set_surface_persist(surface_persist_to_transcript(transcript));
    strategy
}

/// 压缩事件 → 领域事件发射（统一事件汇；Start/End bracket 无论 outcome 配对
/// 落盘隐藏 notice——未闭合 bracket 在会话 fork/seed 时识别为已终结生命周期）。
fn compaction_emitter(
    transcript: Arc<Mutex<Session>>,
    emit: &SessionEventEmitter,
) -> CompactionEmitter {
    let emit = Arc::clone(emit);
    Arc::new(move |event: &CompactionEvent| {
        let wire = match event {
            CompactionEvent::Start { source } => {
                append_compaction_bracket(
                    &transcript,
                    "compaction_start",
                    &serde_json::json!({ "source": source.as_ref() }).to_string(),
                );
                SessionEvent::CompactionStart {
                    source: source.to_string(),
                }
            }
            CompactionEvent::Summary {
                text,
                messages_summarized,
                pre_tokens,
                post_tokens,
                uuid,
            } => SessionEvent::CompactionSummary {
                text: text.to_string(),
                messages_summarized: *messages_summarized,
                pre_tokens: *pre_tokens,
                post_tokens: *post_tokens,
                uuid: uuid.clone(),
            },
            CompactionEvent::End {
                outcome,
                reason,
                pre_compact_tokens,
                post_compact_tokens,
                messages_summarized,
                context,
            } => {
                append_compaction_bracket(
                    &transcript,
                    "compaction_end",
                    &serde_json::json!({
                        "outcome": outcome.as_str(),
                        "reason": reason.as_ref().map(std::convert::AsRef::as_ref),
                        "pre_compact_tokens": pre_compact_tokens,
                        "post_compact_tokens": post_compact_tokens,
                        "messages_summarized": messages_summarized,
                    })
                    .to_string(),
                );
                // 失败/中止终态可见 notice（dsh `command/done{error}` 对齐）：
                // live 由本事件就地转终态，reload 靠落盘 notice 重建分隔线——
                // 此前失败仅落隐藏 bracket，刷新后反馈丢失（live/reload 不一致）。
                // uuid 随事件下发，两侧同 id 收敛不产生重复分隔线。
                let notice_uuid = match outcome {
                    CompactionOutcome::Failed => append_compaction_outcome_notice(
                        &transcript,
                        "compact_failed",
                        "历史对话压缩失败",
                    ),
                    CompactionOutcome::Cancelled => append_compaction_outcome_notice(
                        &transcript,
                        "compaction_cancelled",
                        "压缩已中止",
                    ),
                    CompactionOutcome::Completed => String::new(),
                };
                SessionEvent::CompactionEnd {
                    outcome: outcome.as_str().to_string(),
                    reason: reason.as_ref().map(std::string::ToString::to_string),
                    pre_compact_tokens: *pre_compact_tokens,
                    post_compact_tokens: *post_compact_tokens,
                    messages_summarized: *messages_summarized,
                    context: *context,
                    uuid: notice_uuid,
                }
            }
            CompactionEvent::Prune {
                count,
                tokens_saved,
            } => SessionEvent::CompactionPrune {
                count: *count,
                tokens_saved: *tokens_saved,
            },
        };
        (emit)(&wire);
    })
}

/// 落盘回调：仅 transcript notice（`kind="compacted"`，text = payload JSON），
/// 返回 uuid 随 `compaction_summary` 事件同源下发（live 分隔线 / 重读投影对键）；
/// 实时广播由事件流承担（`Notice{compacted}` 广播退役，与子代理宿主共享
/// `append_compaction_notice` 单一写入点）。
fn compaction_persist(transcript: Arc<Mutex<Session>>) -> PersistFn {
    Arc::new(move |payload: &PersistedCompaction| append_compaction_notice(&transcript, payload))
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
