//! 复合事件汇（自 `ava-server::SubAgentHostImpl` 公共化，演进方案 §3.4）：
//! 额外汇（落盘桥等）→ 聚合（正文/用量/工具计数）→ 进度回调（节流）。
//!
//! 组装顺序约定：S2 起 JournalWriter → Broadcaster → 进度回调（D8）；S1 =
//! `extra` → 进度回调。聚合口径（`ProgressState`）同时是 [`super::AgentOutput`]
//! 的结果来源，三宿主共享同一份正文提取与用量累计语义。

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::agents::SubAgentProgress;
use crate::event::{AgentEvent, EventSink};
use crate::message::StopReason;

/// 进度节流窗口：thought 增量按窗口合并，工具边界与轮末强制发送。
const PROGRESS_THROTTLE: Duration = Duration::from_millis(500);

/// thinking 尾段上限（字节）：长思考只回传最新动向，控制进度事件体积。
const THINKING_TAIL_LIMIT: usize = 6000;

/// 进度回调的共享形态（`SubAgentProgressFn` 的 Arc 包装——EventSink 需按值
/// 持有回调，Box 不满足 Clone，统一经 Arc 共享）。
pub type ProgressCallback = Arc<dyn Fn(SubAgentProgress) + Send + Sync>;

/// 进度回调钩子：身份（`SubAgentProgress` 载荷字段，宿主提供）+ 回调。
#[derive(Clone)]
pub struct ProgressHook {
    pub agent_id: String,
    pub agent_type: String,
    pub callback: ProgressCallback,
}

/// 进度聚合状态（EventSink 为同步 `Fn`，经 Mutex 累积）。
#[derive(Default)]
pub struct ProgressState {
    /// 最后一条非空 assistant 正文（run 结果 `output` 来源）：thinking 模型
    /// 最终轮 text 常为空白，若用全程累积拼接回传，调用方拿到的是过程日志
    /// 而非最终汇报（对齐 claude-code Agent 工具「返回最后一条 assistant 文本」语义）。
    pub text: String,
    /// 全程正文累积（progress `thought` 快照来源，保持过程轨迹语义）。
    pub narrative: String,
    /// thinking 尾段（progress `thought_thinking` 快照来源，仅保留最新动向）。
    pub thinking_tail: String,
    pub tool_count: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub(crate) last_emit: Option<Instant>,
}

impl ProgressState {
    /// 事件吸收：累积输出文本 / 工具计数 / 用量（节流边界用
    /// ToolExecutionEnd/MessageEnd/StepEnd/TurnEnd——harness 无 IterationEnd）。
    pub fn absorb(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::MessageEnd { message: crate::message::AgentMessage::Assistant(a) } => {
                // 用量累计（每步 assistant；Error/Aborted 落定不携带实测 usage，
                // 不计入）。
                if !matches!(a.stop_reason, StopReason::Error | StopReason::Aborted) {
                    self.input_tokens += u64::from(a.usage.input_tokens);
                    self.output_tokens += u64::from(a.usage.output_tokens);
                }
                let mut joined = String::new();
                let mut thinking = String::new();
                for block in &a.content {
                    match block {
                        ava_providers::ContentBlock::Text { text } => joined.push_str(text),
                        ava_providers::ContentBlock::Thinking { thinking: t } => {
                            thinking.push_str(t)
                        }
                        _ => {}
                    }
                }
                self.narrative.push_str(&joined);
                // 仅非空正文替换：最终轮 text 为空白时保留最后一条有效汇报。
                if !joined.trim().is_empty() {
                    self.text = joined;
                }
                // thinking 尾段：长思考只保留最新动向（控制进度事件体积）。
                if !thinking.is_empty() {
                    self.thinking_tail.push_str(&thinking);
                    let overflow = self.thinking_tail.len().saturating_sub(THINKING_TAIL_LIMIT);
                    if overflow > 0 {
                        let start = (overflow..=self.thinking_tail.len())
                            .find(|i| self.thinking_tail.is_char_boundary(*i))
                            .unwrap_or(self.thinking_tail.len());
                        self.thinking_tail.drain(..start);
                    }
                }
            }
            AgentEvent::ToolExecutionStart { .. } => self.tool_count += 1,
            _ => {}
        }
    }
}

/// 聚合快照（run 收口后的 `AgentOutput` 结果来源）。
#[derive(Debug, Clone, Default)]
pub struct ProgressSnapshot {
    pub output: String,
    pub tool_count: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// 聚合快照读取。
pub fn snapshot(state: &Mutex<ProgressState>) -> ProgressSnapshot {
    let st = lock(state);
    ProgressSnapshot {
        output: st.text.clone(),
        tool_count: st.tool_count,
        input_tokens: st.input_tokens,
        output_tokens: st.output_tokens,
    }
}

/// 复合事件汇：额外汇（落盘桥等，逐个收到同一事件克隆）→ 聚合 → 进度回调。
pub fn sink_chain(
    extra: Vec<EventSink>,
    state: Arc<Mutex<ProgressState>>,
    progress: Option<ProgressHook>,
) -> EventSink {
    Arc::new(move |event: AgentEvent| {
        for sink in &extra {
            sink(event.clone());
        }
        state.lock().unwrap_or_else(PoisonError::into_inner).absorb(&event);
        if let Some(hook) = progress.as_ref() {
            let flash = flash_of(&event);
            emit_progress(&state, Some(hook), flash, force_of(&event));
        }
    })
}

/// 工具瞬间快照：start（带 args）或 finish（带 status/result）。
pub type ToolFlash = (String, Option<serde_json::Value>, Option<String>, Option<String>);

fn flash_of(event: &AgentEvent) -> Option<ToolFlash> {
    match event {
        AgentEvent::ToolExecutionStart { tool_name, args, .. } => {
            Some((tool_name.clone(), Some(args.clone()), None, None))
        }
        AgentEvent::ToolExecutionEnd { tool_name, result, is_error, .. } => {
            let mut text = String::new();
            for block in &result.content {
                if let ava_providers::ContentBlock::Text { text: piece } = block {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(piece);
                }
            }
            let status = if *is_error { "error" } else { "ok" };
            Some((tool_name.clone(), None, Some(status.into()), Some(text)))
        }
        _ => None,
    }
}

fn force_of(event: &AgentEvent) -> bool {
    // 工具边界与步/轮末强制回调；流式文本增量按窗口节流。
    matches!(
        event,
        AgentEvent::ToolExecutionStart { .. }
            | AgentEvent::ToolExecutionEnd { .. }
            | AgentEvent::StepEnd { .. }
            | AgentEvent::TurnEnd { .. }
    )
}

/// 节流进度回调：距上次 < 窗口且非强制时跳过；`force`（run 收口）必达。
pub fn emit_progress(
    state: &Mutex<ProgressState>,
    hook: Option<&ProgressHook>,
    flash: Option<ToolFlash>,
    force: bool,
) {
    let Some(hook) = hook else { return };
    let mut st = lock(state);
    let now = Instant::now();
    if !force
        && st
            .last_emit
            .map(|t| now.duration_since(t) < PROGRESS_THROTTLE)
            .unwrap_or(false)
    {
        return;
    }
    st.last_emit = Some(now);
    let tokens = (st.input_tokens + st.output_tokens).min(u32::MAX as u64) as u32;
    (hook.callback)(SubAgentProgress {
        agent_id: hook.agent_id.clone(),
        agent_type: hook.agent_type.clone(),
        thought: st.narrative.clone(),
        thought_thinking: (!st.thinking_tail.is_empty()).then(|| st.thinking_tail.clone()),
        last_tool: flash.as_ref().map(|f| f.0.clone()),
        last_tool_args: flash.as_ref().and_then(|f| f.1.clone()),
        last_tool_status: flash.as_ref().and_then(|f| f.2.clone()),
        last_tool_result: flash.as_ref().and_then(|f| f.3.clone()),
        tool_count: st.tool_count,
        tokens,
    });
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[path = "sink_tests.rs"]
mod tests;
