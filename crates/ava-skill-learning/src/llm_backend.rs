//! LLM 分析后端（复用 `ava-providers::Provider`，含熔断 + 降级）。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::backend::{ObserverBackend, ObserverBackendContext};
use crate::config::get_skill_learning_config;
use crate::heuristic;
use crate::instinct::InstinctCandidate;
use crate::types::{
    InstinctDomain, InstinctSource, ObservationEvent, ObservationOutcome, SkillLearningScope,
    SkillObservation,
};

/// 每次调用送入的观察条数上限（取尾部）。
const MAX_OBSERVATIONS_PER_CALL: usize = 30;
/// 每次调用最多产出的候选数。
const MAX_CANDIDATES_PER_CALL: usize = 3;
/// 候选单条证据长度上限（字符）。
const MAX_EVIDENCE_CHARS: usize = 200;

/// 分析 system prompt（约定 JSON schema、
/// trigger/action 长度上限、evidence 1..3 必填、scope 判定与保密规则）。
const LLM_OBSERVER_SYSTEM_PROMPT: &str = "You analyse a short sequence of observations from a coding-assistant session (user messages, tool invocations with outcomes, assistant messages) and extract atomic, reusable \"instincts\" — behavioural patterns that would help the assistant act correctly in future similar situations.\n\
Respond with ONLY a JSON array (no prose, no code fences, no commentary). Each item must match this schema:\n\
\n\
{\n\
  \"trigger\": string,        // <= 80 chars, short phrase describing WHEN the instinct applies\n\
  \"action\": string,         // <= 120 chars, short phrase describing WHAT to do\n\
  \"confidence\": number,     // 0..1 — how strongly these observations support the pattern\n\
  \"domain\": \"workflow\"|\"testing\"|\"debugging\"|\"code-style\"|\"security\"|\"git\"|\"project\",\n\
  \"scope\": \"project\"|\"global\",\n\
  \"evidence\": string[]      // 1..3 short excerpts copied/paraphrased from the observations\n\
}\n\
\n\
Rules:\n\
- Return [] if nothing clearly reusable. No guessing.\n\
- At most 3 items, highest confidence first.\n\
- confidence > 0.7 only when observations show the pattern in action (a correction followed by a successful retry, a repeated sequence, an explicit rule).\n\
- Never include secrets, tokens, full file contents, or personally-identifying data.\n\
- Scope \"global\" only when the pattern is obviously project-agnostic (generic testing, git hygiene); default to \"project\".";

/// LLM 后端状态。
#[derive(Default)]
struct CircuitState {
    consecutive_failures: AtomicU32,
    last_failure_at: AtomicU64,
}

/// LLM 后端。
pub struct LlmObserverBackend {
    provider: Arc<dyn ava_providers::Provider>,
    model: String,
    circuit: CircuitState,
    /// 已用调用数（session 节流）。
    calls: AtomicU32,
    /// 降级开关（测试用）。
    force_degrade: Mutex<bool>,
}

impl LlmObserverBackend {
    pub fn new(provider: Arc<dyn ava_providers::Provider>, model: impl Into<String>) -> Self {
        Self {
            provider,
            model: model.into(),
            circuit: CircuitState::default(),
            calls: AtomicU32::new(0),
            force_degrade: Mutex::new(false),
        }
    }

    fn circuit_open(&self) -> bool {
        let cfg = get_skill_learning_config();
        let failures = self.circuit.consecutive_failures.load(Ordering::Relaxed);
        if failures < cfg.llm.failure_threshold {
            return false;
        }
        let last = self.circuit.last_failure_at.load(Ordering::Relaxed);
        let now = now_ms();
        now.saturating_sub(last) < cfg.llm.circuit_cooldown_ms
    }

    fn record_failure(&self) {
        self.circuit.consecutive_failures.fetch_add(1, Ordering::Relaxed);
        self.circuit.last_failure_at.store(now_ms(), Ordering::Relaxed);
    }

    fn record_success(&self) {
        self.circuit.consecutive_failures.store(0, Ordering::Relaxed);
    }

    fn session_exhausted(&self) -> bool {
        let cfg = get_skill_learning_config();
        self.calls.load(Ordering::Relaxed) >= cfg.llm.max_calls_per_session
    }

    /// 渲染 user prompt（尾部 30 条 + 提取指令）。
    fn render_user_prompt(observations: &[SkillObservation]) -> String {
        let start = observations.len().saturating_sub(MAX_OBSERVATIONS_PER_CALL);
        let rendered = observations[start..]
            .iter()
            .enumerate()
            .map(|(i, o)| render_observation(o, i))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "Observations (chronological, newest last):\n{rendered}\n\n\
             Extract up to {MAX_CANDIDATES_PER_CALL} atomic instincts. JSON array only."
        )
    }

    /// 解析 LLM 响应（trigger/action 截断、
    /// evidence 1..3 必填——空则整体无候选、scope、confidence clamp、observation ids）。
    fn parse_response(
        text: &str,
        ctx: &ObserverBackendContext,
        observation_ids: &[String],
    ) -> Vec<InstinctCandidate> {
        let trimmed = text.trim();
        let start = trimmed.find('[');
        let end = trimmed.rfind(']');
        let (Some(start), Some(end)) = (start, end) else {
            return Vec::new();
        };
        let json = &trimmed[start..=end];
        let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
            return Vec::new();
        };
        let Some(arr) = value.as_array() else {
            return Vec::new();
        };
        arr.iter()
            .take(MAX_CANDIDATES_PER_CALL)
            .filter_map(|item| normalise_candidate(item, ctx, observation_ids))
            .collect()
    }
}

/// 归一化单个候选：trigger/action 非空且截断、
/// evidence 非空（1..3 条）、domain/scope 兜底、confidence clamp。
fn normalise_candidate(
    item: &serde_json::Value,
    ctx: &ObserverBackendContext,
    observation_ids: &[String],
) -> Option<InstinctCandidate> {
    let trigger = string_field(item.get("trigger"), 80)?;
    let action = string_field(item.get("action"), 120)?;
    let evidence = evidence_field(item.get("evidence"));
    if evidence.is_empty() {
        return None;
    }
    let scope = match item.get("scope").and_then(serde_json::Value::as_str) {
        Some("global") => SkillLearningScope::Global,
        _ => SkillLearningScope::Project,
    };
    Some(InstinctCandidate {
        trigger,
        action,
        confidence: clamp_unit_interval(item.get("confidence")),
        domain: item
            .get("domain")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_domain)
            .unwrap_or(InstinctDomain::Project),
        source: InstinctSource::SessionObservation,
        scope,
        project_id: ctx.project_id.clone(),
        project_name: ctx.project_name.clone(),
        evidence,
        evidence_outcome: None,
        observation_ids: if observation_ids.is_empty() {
            None
        } else {
            Some(observation_ids.to_vec())
        },
    })
}

/// 字符串字段：trim 非空 + 截断。
fn string_field(value: Option<&serde_json::Value>, max_chars: usize) -> Option<String> {
    let s = value?.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    Some(if s.chars().count() > max_chars {
        s.chars().take(max_chars).collect()
    } else {
        s.to_string()
    })
}

/// confidence 非数值兜底 0.5，clamp 到 0..1。
fn clamp_unit_interval(value: Option<&serde_json::Value>) -> f64 {
    match value.and_then(serde_json::Value::as_f64) {
        Some(v) if v.is_finite() => v.clamp(0.0, 1.0),
        _ => 0.5,
    }
}

/// evidence 字段：1..3 条非空字符串，单条 ≤200 字符截断。
fn evidence_field(value: Option<&serde_json::Value>) -> Vec<String> {
    let Some(arr) = value.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(s) = entry.as_str() else { continue };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > MAX_EVIDENCE_CHARS {
            let cut: String = trimmed.chars().take(MAX_EVIDENCE_CHARS).collect();
            out.push(format!("{cut}…"));
        } else {
            out.push(trimmed.to_string());
        }
        if out.len() == 3 {
            break;
        }
    }
    out
}

/// 渲染单条观察（格式 `#n | event=… | tool=… | outcome=… |
/// text="…" | in="…" | out="…"`，text 200 / in 120 / out 120 截断）。
fn render_observation(o: &SkillObservation, index: usize) -> String {
    let mut segments = vec![format!("#{}", index + 1), format!("event={}", event_name(o.event))];
    if let Some(tool) = &o.tool_name {
        segments.push(format!("tool={tool}"));
    }
    if let Some(outcome) = outcome_name(o.outcome) {
        segments.push(format!("outcome={outcome}"));
    }
    if let Some(text) = &o.message_text {
        segments.push(format!("text={:?}", truncate(text, 200)));
    }
    if let Some(input) = &o.tool_input {
        segments.push(format!("in={:?}", truncate(input, 120)));
    }
    if let Some(output) = &o.tool_output {
        segments.push(format!("out={:?}", truncate(output, 120)));
    }
    segments.join(" | ")
}

/// 超长截断（字符边界，尾部省略号）。
fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let cut: String = value.chars().take(max_chars).collect();
    format!("{cut}…")
}

/// 事件 serde 名（snake_case，与观察 JSONL 落盘格式一致）。
fn event_name(event: ObservationEvent) -> &'static str {
    match event {
        ObservationEvent::UserMessage => "user_message",
        ObservationEvent::AssistantMessage => "assistant_message",
        ObservationEvent::ToolStart => "tool_start",
        ObservationEvent::ToolComplete => "tool_complete",
    }
}

/// 结果 serde 名（snake_case，与观察 JSONL 落盘格式一致）。
fn outcome_name(outcome: Option<ObservationOutcome>) -> Option<&'static str> {
    match outcome {
        Some(ObservationOutcome::Success) => Some("success"),
        Some(ObservationOutcome::Failure) => Some("failure"),
        Some(ObservationOutcome::Unknown) => Some("unknown"),
        Some(ObservationOutcome::Interrupted) => Some("interrupted"),
        None => None,
    }
}

fn parse_domain(s: &str) -> Option<InstinctDomain> {
    match s {
        "workflow" => Some(InstinctDomain::Workflow),
        "testing" => Some(InstinctDomain::Testing),
        "debugging" => Some(InstinctDomain::Debugging),
        "code_style" | "code-style" => Some(InstinctDomain::CodeStyle),
        "security" => Some(InstinctDomain::Security),
        "git" => Some(InstinctDomain::Git),
        "project" => Some(InstinctDomain::Project),
        _ => None,
    }
}

#[async_trait]
impl ObserverBackend for LlmObserverBackend {
    fn name(&self) -> &'static str {
        "llm"
    }

    fn analyze(
        &self,
        observations: &[SkillObservation],
        ctx: &ObserverBackendContext,
    ) -> Vec<InstinctCandidate> {
        // 同步 trait 中不能 await；这里用 tokio 运行时阻塞执行 LLM 调用，
        // 失败则降级到启发式（绝不破坏主链路）。
        if self.circuit_open() || self.session_exhausted() || *self.force_degrade.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            return degrade(observations);
        }
        // 与渲染一致：仅取尾部 30 条参与分析，
        // 候选的 observation_ids 也只挂这批 id。
        let start = observations.len().saturating_sub(MAX_OBSERVATIONS_PER_CALL);
        let capped = &observations[start..];
        let observation_ids: Vec<String> = capped.iter().map(|o| o.id.clone()).collect();
        let prompt = Self::render_user_prompt(observations);
        let cfg = get_skill_learning_config();
        let request = ava_providers::types::MessageRequest {
            model: self.model.clone(),
            system: Some(LLM_OBSERVER_SYSTEM_PROMPT.to_string()),
            messages: vec![ava_providers::types::InputMessage::user_text(prompt)],
            max_tokens: 1024,
            temperature: Some(0.2),
            ..Default::default()
        };

        let result = tokio::task::block_in_place(|| {
            let runtime = tokio::runtime::Handle::current();
            runtime.block_on(async {
                let fut = self.provider.send_message(&request, /*on_retry*/ None);
                let timed = tokio::time::timeout(
                    std::time::Duration::from_millis(cfg.llm.timeout_ms),
                    fut,
                );
                timed.await
            })
        });

        self.calls.fetch_add(1, Ordering::Relaxed);

        match result {
            Ok(Ok(response)) => {
                let text = response
                    .content
                    .into_iter()
                    .filter_map(|c| match c {
                        ava_providers::types::ContentBlock::Text { text } => Some(text),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let candidates = Self::parse_response(&text, ctx, &observation_ids);
                if candidates.is_empty() {
                    self.record_failure();
                    return degrade(observations);
                }
                self.record_success();
                candidates
            }
            _ => {
                self.record_failure();
                degrade(observations)
            }
        }
    }
}

fn degrade(observations: &[SkillObservation]) -> Vec<InstinctCandidate> {
    heuristic::heuristic_analyze(observations, None)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 注册 LLM 后端。
pub fn register_llm_backend(
    provider: Arc<dyn ava_providers::Provider>,
    model: impl Into<String>,
) {
    crate::backend::register_observer_backend(Box::new(LlmObserverBackend::new(provider, model)));
}

#[cfg(test)]
#[path = "llm_backend_tests.rs"]
mod tests;
