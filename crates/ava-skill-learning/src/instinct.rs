//! instinct 模型与归一化。

use crate::types::{
    Instinct, InstinctDomain, InstinctSource, InstinctStatus, ObservationOutcome,
    SkillLearningScope, SkillObservation,
};

/// 存储态 instinct（含可选 observation_ids）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StoredInstinct {
    pub instinct: Instinct,
    pub observation_ids: Option<Vec<String>>,
}

/// 分析后端产出的 instinct 候选（尚未分配 id/时间戳/状态）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstinctCandidate {
    pub trigger: String,
    pub action: String,
    pub confidence: f64,
    pub domain: InstinctDomain,
    pub source: InstinctSource,
    pub scope: SkillLearningScope,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub evidence: Vec<String>,
    pub evidence_outcome: Option<ObservationOutcome>,
    pub observation_ids: Option<Vec<String>>,
}

const MAX_EVIDENCE_ENTRIES: usize = 10;

/// 从候选创建 instinct。
pub fn create_instinct(candidate: InstinctCandidate) -> StoredInstinct {
    let now = now_iso();
    let id = build_instinct_id(&candidate.trigger, &candidate.action, candidate.scope);
    normalize_instinct(StoredInstinct {
        instinct: Instinct {
            id,
            trigger: candidate.trigger,
            action: candidate.action,
            confidence: candidate.confidence,
            domain: candidate.domain,
            source: candidate.source,
            scope: candidate.scope,
            project_id: candidate.project_id,
            project_name: candidate.project_name,
            evidence: candidate.evidence,
            evidence_outcome: candidate.evidence_outcome,
            created_at: now.clone(),
            updated_at: now,
            status: InstinctStatus::Pending,
        },
        observation_ids: candidate.observation_ids,
    })
}

/// 归一化：钳制置信度、evidence 去重、id 兜底。
pub fn normalize_instinct(mut stored: StoredInstinct) -> StoredInstinct {
    let mut unique_evidence: Vec<String> = Vec::new();
    for e in stored.instinct.evidence {
        if !e.trim().is_empty() && !unique_evidence.contains(&e) {
            unique_evidence.push(e);
        }
    }
    let start = unique_evidence.len().saturating_sub(MAX_EVIDENCE_ENTRIES);
    stored.instinct.evidence = unique_evidence[start..].to_vec();
    stored.instinct.confidence = clamp_confidence(stored.instinct.confidence);
    if stored.instinct.id.is_empty() {
        stored.instinct.id = build_instinct_id(
            &stored.instinct.trigger,
            &stored.instinct.action,
            stored.instinct.scope,
        );
    }
    if let Some(ids) = stored.observation_ids.as_mut() {
        let mut seen = Vec::new();
        for id in ids.iter() {
            if !seen.contains(id) {
                seen.push(id.clone());
            }
        }
        let start = seen.len().saturating_sub(20);
        *ids = seen[start..].to_vec();
    }
    stored
}

/// 稳定生成 instinct id。
pub fn build_instinct_id(
    trigger: &str,
    action: &str,
    scope: SkillLearningScope,
) -> String {
    let slug: String = format!("{trigger} {action}")
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(48)
        .collect();
    let hash = sha1_hex(&format!("{}\n{}\n{}", scope_str(scope), trigger, action));
    let hash = &hash[..10.min(hash.len())];
    let slug = if slug.is_empty() { "instinct" } else { &slug };
    format!("{slug}-{hash}")
}

/// 置信度钳制到 0..1。
pub fn clamp_confidence(confidence: f64) -> f64 {
    if confidence.is_nan() {
        return 0.0;
    }
    let c = (confidence * 100.0).round() / 100.0;
    c.clamp(0.0, 1.0)
}

/// 判断两条 instinct 是否矛盾（同 trigger，prefer 的目标不同）。
pub fn is_contradicting_instinct(existing: &Instinct, incoming: &Instinct) -> bool {
    if existing.trigger.to_lowercase() != incoming.trigger.to_lowercase() {
        return false;
    }
    let e_prefer = preferred_target(&existing.action);
    let i_prefer = preferred_target(&incoming.action);
    match (e_prefer, i_prefer) {
        (Some(e), Some(i)) => e != i,
        _ => false,
    }
}

/// 从 action 中提取 prefer/avoid 的目标。
fn preferred_target(action: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)prefer\s+([^;.]+)").ok()?;
    re.captures(action)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_lowercase())
        .filter(|s| !s.is_empty())
}

/// 从观察构造候选的基础字段。
pub fn candidate_from_observation(
    observation: &SkillObservation,
    project_id: Option<&str>,
    project_name: Option<&str>,
) -> InstinctCandidate {
    let evidence = observation
        .message_text
        .clone()
        .or_else(|| observation.tool_output.clone())
        .or_else(|| observation.tool_input.clone())
        .or_else(|| observation.tool_name.clone())
        .unwrap_or_else(|| observation.id.clone());
    InstinctCandidate {
        trigger: String::new(),
        action: String::new(),
        confidence: 0.5,
        domain: InstinctDomain::Project,
        source: InstinctSource::SessionObservation,
        scope: SkillLearningScope::Project,
        project_id: project_id.map(std::string::ToString::to_string),
        project_name: project_name.map(std::string::ToString::to_string),
        evidence: vec![evidence],
        evidence_outcome: None,
        observation_ids: Some(vec![observation.id.clone()]),
    }
}

fn scope_str(scope: SkillLearningScope) -> &'static str {
    match scope {
        SkillLearningScope::Project => "project",
        SkillLearningScope::Global => "global",
    }
}

fn sha1_hex(value: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(value.as_bytes());
    let out = hasher.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    unix_to_iso(secs)
}

pub(crate) fn unix_to_iso(secs: u64) -> String {
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

// 从儒略日天数计算公历日期（Howard Hinnant 算法）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
#[path = "instinct_tests.rs"]
mod tests;
