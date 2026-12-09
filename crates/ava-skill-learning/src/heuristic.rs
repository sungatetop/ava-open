//! 启发式分析后端。

use crate::backend::{ObserverBackend, ObserverBackendContext};
use crate::instinct::{candidate_from_observation, InstinctCandidate};
use crate::types::{
    InstinctDomain, ObservationEvent, ObservationOutcome, SkillLearningScope, SkillObservation,
};

/// 启发式分析：提取用户纠正 / 工具错误-成功 / 重复序列 / 项目约定。
pub fn heuristic_analyze(
    observations: &[SkillObservation],
    _options: Option<&HeuristicOptions>,
) -> Vec<InstinctCandidate> {
    let mut out = Vec::new();
    out.extend(extract_user_corrections(observations));
    out.extend(extract_tool_error_resolutions(observations));
    out.extend(extract_repeated_tool_sequences(observations));
    out.extend(extract_project_conventions(observations));
    out
}

/// 启发式选项。
#[derive(Debug, Clone, Default)]
pub struct HeuristicOptions {
    pub min_repeated_sequence_count: Option<usize>,
}

/// 用户纠正提取：解析「不要 X，用 Y」/「应该 Z」。
pub fn extract_user_corrections(
    observations: &[SkillObservation],
) -> Vec<InstinctCandidate> {
    let mut out = Vec::new();
    for (idx, obs) in observations.iter().enumerate() {
        if obs.event != ObservationEvent::UserMessage {
            continue;
        }
        let Some(text) = obs.message_text.as_deref() else {
            continue;
        };
        let text = text.trim();
        let Some((trigger, action)) = parse_correction(text) else {
            continue;
        };
        let mut base = candidate_from_observation(obs, None, None);
        base.trigger = trigger;
        base.action = action;
        base.confidence = 0.7;
        base.domain = infer_domain(text);
        base.scope = SkillLearningScope::Project;
        base.evidence = vec![text.to_string()];
        base.evidence_outcome = recent_outcome_before(observations, idx);
        out.push(base);
    }
    out
}

/// 工具错误-成功解析模式。
pub fn extract_tool_error_resolutions(
    observations: &[SkillObservation],
) -> Vec<InstinctCandidate> {
    let mut out = Vec::new();
    for i in 0..observations.len() {
        let current = &observations[i];
        if current.event != ObservationEvent::ToolComplete
            || current.outcome != Some(ObservationOutcome::Failure)
        {
            continue;
        }
        let Some(tool_name) = current.tool_name.clone() else {
            continue;
        };
        let later = observations[i + 1..]
            .iter()
            .take(6)
            .find(|n| {
                n.event == ObservationEvent::ToolComplete
                    && n.outcome == Some(ObservationOutcome::Success)
                    && n.tool_name.as_deref() == Some(tool_name.as_str())
            })
            .cloned();
        let Some(success) = later else {
            continue;
        };
        let mut base = candidate_from_observation(current, None, None);
        base.trigger = format!("When {tool_name} fails during this project");
        base.action = format!(
            "Use the follow-up successful {tool_name} invocation as the resolution pattern before retrying blindly."
        );
        base.confidence = 0.5;
        base.domain = InstinctDomain::Debugging;
        base.scope = SkillLearningScope::Project;
        base.evidence = vec![
            current
                .tool_output
                .clone()
                .unwrap_or_else(|| format!("{tool_name} failed")),
            success
                .tool_output
                .clone()
                .unwrap_or_else(|| format!("{tool_name} succeeded")),
        ];
        base.evidence_outcome = Some(ObservationOutcome::Success);
        out.push(base);
    }
    out
}

/// 重复工具序列（Grep→Read→Edit）。
pub fn extract_repeated_tool_sequences(
    observations: &[SkillObservation],
) -> Vec<InstinctCandidate> {
    let min_count = 2;
    let tool_events: Vec<&SkillObservation> = observations
        .iter()
        .filter(|o| {
            o.event == ObservationEvent::ToolStart || o.event == ObservationEvent::ToolComplete
        })
        .collect();
    let names: Vec<&str> = tool_events
        .iter()
        .map(|o| o.tool_name.as_deref().unwrap_or(""))
        .collect();
    let sequence = ["Grep", "Read", "Edit"];
    let mut count = 0;
    let mut matched_ids: Vec<String> = Vec::new();
    for i in 0..names.len().saturating_sub(sequence.len()) + 1 {
        let matches = sequence
            .iter()
            .enumerate()
            .all(|(offset, name)| names.get(i + offset) == Some(name));
        if matches {
            count += 1;
            matched_ids.extend(
                tool_events[i..i + sequence.len()]
                    .iter()
                    .map(|o| o.id.clone()),
            );
        }
    }
    if count < min_count {
        return Vec::new();
    }
    let first = tool_events
        .iter()
        .find(|o| matched_ids.contains(&o.id))
        .map(|o| (*o).clone());
    let evidence = format!("Observed {count} repeated Grep -> Read -> Edit workflow sequences.");
    let mut base = candidate_from_observation(first.as_ref().unwrap_or(&observations[0]), None, None);
    base.trigger = "When changing code in this project".to_string();
    base.action =
        "Prefer the Grep -> Read -> Edit workflow: locate symbols, inspect context, then apply the smallest edit."
            .to_string();
    base.confidence = if count >= 3 { 0.65 } else { 0.5 };
    base.domain = InstinctDomain::Workflow;
    base.scope = SkillLearningScope::Project;
    base.evidence = vec![evidence];
    base.evidence_outcome = Some(ObservationOutcome::Success);
    base.observation_ids = Some(matched_ids);
    vec![base]
}

/// 项目约定提取。
pub fn extract_project_conventions(
    observations: &[SkillObservation],
) -> Vec<InstinctCandidate> {
    let mut out = Vec::new();
    for (idx, obs) in observations.iter().enumerate() {
        if obs.event != ObservationEvent::UserMessage {
            continue;
        }
        let Some(text) = obs.message_text.as_deref() else {
            continue;
        };
        let text = text.trim();
        if !is_project_convention(text) {
            continue;
        }
        let mut base = candidate_from_observation(obs, None, None);
        base.trigger = "When working in this project".to_string();
        base.action = format!("Follow the project convention: {text}");
        base.confidence = 0.4;
        base.domain = InstinctDomain::Project;
        base.scope = SkillLearningScope::Project;
        base.evidence = vec![text.to_string()];
        base.evidence_outcome = recent_outcome_before(observations, idx);
        out.push(base);
    }
    out
}

fn recent_outcome_before(
    observations: &[SkillObservation],
    index: usize,
) -> Option<ObservationOutcome> {
    for i in (0..index).rev() {
        if observations[i].event == ObservationEvent::ToolComplete {
            return observations[i]
                .outcome
                .filter(|o| *o != ObservationOutcome::Interrupted);
        }
    }
    None
}

fn is_project_convention(text: &str) -> bool {
    let re = regex::Regex::new(r"(?i)项目约定|规范|必须|convention|always|must")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    re.is_match(text)
}

fn parse_correction(text: &str) -> Option<(String, String)> {
    let no_use = regex::Regex::new(
        r"(?:不要|别|不要再)\s*(?:用|使用)\s*([^，,。.;；]+?)\s*[，,]\s*(?:应该|应|请)?\s*(?:用|使用|改用)\s*([^，,。.;；]+)",
    )
    .ok()?;
    let english = regex::Regex::new(
        r"(?:do not|don't|avoid)\s+(?:use\s+)?([^,.;]+)[,;\s]+(?:use|prefer)\s+([^,.;]+)",
    )
    .ok()?;
    let should = regex::Regex::new(r"(?:你应该|应该先|must|should)\s*([^，,。.;；]+)").ok()?;

    if let Some(caps) = no_use.captures(text) {
        let avoid = caps.get(1)?.as_str().trim();
        let prefer = caps.get(2)?.as_str().trim();
        return Some((
            format!("When choosing between {avoid} and {prefer}"),
            format!("Prefer {prefer}; avoid {avoid}."),
        ));
    }
    if let Some(caps) = english.captures(text) {
        let avoid = caps.get(1)?.as_str().trim();
        let prefer = caps.get(2)?.as_str().trim();
        return Some((
            format!("When choosing between {avoid} and {prefer}"),
            format!("Prefer {prefer}; avoid {avoid}."),
        ));
    }
    if let Some(caps) = should.captures(text) {
        let prefer = caps.get(1)?.as_str().trim();
        return Some((
            "When this user gives a corrective instruction".to_string(),
            format!("Prefer this corrected action: {prefer}."),
        ));
    }
    None
}

fn infer_domain(text: &str) -> InstinctDomain {
    let lowered = text.to_lowercase();
    let test_re = regex::Regex::new(r"test|mock|testing-library|vitest|jest|bun test")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if test_re.is_match(&lowered) {
        return InstinctDomain::Testing;
    }
    let git_re = regex::Regex::new(r"git|commit|branch")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if git_re.is_match(&lowered) {
        return InstinctDomain::Git;
    }
    let sec_re = regex::Regex::new(r"security|secret|token|password")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if sec_re.is_match(&lowered) {
        return InstinctDomain::Security;
    }
    let style_re = regex::Regex::new(r"style|format|lint|naming")
        .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
    if style_re.is_match(&lowered) {
        return InstinctDomain::CodeStyle;
    }
    InstinctDomain::Project
}

/// 启发式后端实现。
pub struct HeuristicObserverBackend;

impl ObserverBackend for HeuristicObserverBackend {
    fn name(&self) -> &'static str {
        "heuristic"
    }
    fn analyze(
        &self,
        observations: &[SkillObservation],
        _ctx: &ObserverBackendContext,
    ) -> Vec<InstinctCandidate> {
        heuristic_analyze(observations, None)
    }
}

/// 注册启发式后端（默认）。
pub fn register_heuristic_backend() {
    crate::backend::register_observer_backend(Box::new(HeuristicObserverBackend));
}

#[cfg(test)]
#[path = "heuristic_tests.rs"]
mod tests;
