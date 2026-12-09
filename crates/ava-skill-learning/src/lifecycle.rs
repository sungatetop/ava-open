//! 生命周期：skill 去重与 create/merge/replace 决策与执行。
//!
//! 关键决策点：
//! - 重叠打分 = 交集 / min(两侧词集)（包含度；非 Jaccard）。
//! - Replace 需同时满足：重叠 ≥0.72 且草稿置信度 ≥0.75 且
//!   （目标已 superseded/archived ‖ 置信度差 ≥0.15 ‖ 内容增量 >160 字符）。
//! - Merge 写旁路补丁 `learned-skill.patch.md`，不修改目标内容。
//! - Replace 先归档（`.archive/<name>-<ts>/` + replacement-manifest.json）再写入新 skill。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::types::LearnedSkillDraft;

/// 重叠低于此值视为无重叠 → Create。
pub const CREATE_OVERLAP_THRESHOLD: f64 = 0.18;
/// 部分重叠 → Merge 补丁。
pub const MERGE_OVERLAP_THRESHOLD: f64 = 0.35;
/// 高重叠 → 候选 Replace。
pub const REPLACE_OVERLAP_THRESHOLD: f64 = 0.72;
/// Replace 要求草稿置信度下限。
const REPLACE_MIN_DRAFT_CONFIDENCE: f64 = 0.75;
/// 目标缺省置信度（目标无 confidence 字段时取 0.5）。
const REPLACE_DEFAULT_TARGET_CONFIDENCE: f64 = 0.5;
/// Replace 的置信度差门槛。
const REPLACE_MIN_CONFIDENCE_GAP: f64 = 0.15;
/// Replace 的内容增量门槛：新草稿比目标多出的字符数。
const REPLACE_CONTENT_GAP_CHARS: usize = 160;

/// 已有 skill 记录。
#[derive(Debug, Clone)]
pub struct ExistingSkill {
    pub name: String,
    pub description: String,
    pub content: String,
    pub path: String,
    /// frontmatter 中的 origin === "skill-learning"。
    pub is_skill_learning_generated: bool,
    /// frontmatter 中的 confidence（缺失时由决策层用缺省 0.5）。
    pub confidence: Option<f64>,
    /// frontmatter 中的 status（如 superseded / archived）。
    pub status: Option<String>,
}

impl ExistingSkill {
    /// 从 SKILL.md 内容构造：解析 frontmatter 的 name/description/confidence/status/origin。
    pub fn from_content(dir_name: String, path: String, content: String) -> Self {
        let name = frontmatter_field(&content, "name").unwrap_or(dir_name);
        let description = frontmatter_field(&content, "description").unwrap_or_default();
        Self {
            confidence: frontmatter_field(&content, "confidence").and_then(|v| v.parse::<f64>().ok()),
            status: frontmatter_field(&content, "status"),
            is_skill_learning_generated: is_skill_learning_generated(&content),
            name,
            description,
            content,
            path,
        }
    }
}

/// 生命周期决策（create/merge/replace + 用户手写 skill 保护）。
#[derive(Debug, Clone)]
pub enum SkillLifecycleDecision {
    /// 无重叠或重叠过低 → 新建。
    Create,
    /// 部分重叠 → 向目标写旁路补丁（不修改目标内容）。
    Merge { target: ExistingSkill },
    /// 高重叠且草稿更优 → 先归档目标再写入新 skill。
    Replace { target: ExistingSkill },
    /// 目标是用户手写 skill，绝不触碰。
    Skip,
}

/// 决策执行结果。
#[derive(Debug, Default)]
pub struct ApplyOutcome {
    pub active_path: Option<PathBuf>,
    pub archived_path: Option<PathBuf>,
    pub manifest_path: Option<PathBuf>,
    pub patch_path: Option<PathBuf>,
}

/// 词重叠打分：交集 / min(两侧词集)（包含度公式）。
pub fn overlap_score(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let common = a.intersection(b).count() as f64;
    let denom = a.len().min(b.len()) as f64;
    if denom == 0.0 { 0.0 } else { common / denom }
}

/// 任意文本产物间的词重叠打分（agent/command 等扁平产物复用；
/// 消费侧以 `CREATE_OVERLAP_THRESHOLD`（0.18）判定「存在重叠」）。
pub fn text_overlap(draft_text: &str, existing_text: &str) -> f64 {
    overlap_score(&tokenize(draft_text), &tokenize(existing_text))
}

/// 草稿与既有 skills 的重叠打分（≥0.18 过滤，按分数降序）。
pub fn compare_existing_artifacts(
    draft: &LearnedSkillDraft,
    existing: &[ExistingSkill],
) -> Vec<(ExistingSkill, f64)> {
    let draft_terms = draft_terms(draft);
    let mut scored: Vec<(ExistingSkill, f64)> = existing
        .iter()
        .map(|skill| {
            let terms = skill_terms(skill);
            (skill.clone(), overlap_score(&draft_terms, &terms))
        })
        .filter(|(_, score)| *score >= CREATE_OVERLAP_THRESHOLD)
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored
}

/// 生命周期决策。
pub fn decide_skill_lifecycle(
    draft: &LearnedSkillDraft,
    existing: &[ExistingSkill],
) -> SkillLifecycleDecision {
    let scored = compare_existing_artifacts(draft, existing);
    let Some((best, overlap)) = scored.first() else {
        return SkillLifecycleDecision::Create;
    };
    if !best.is_skill_learning_generated {
        // 绝不触碰用户手写 skill（skip 判定提前到决策层）。
        return SkillLifecycleDecision::Skip;
    }
    if *overlap >= REPLACE_OVERLAP_THRESHOLD
        && draft.confidence >= REPLACE_MIN_DRAFT_CONFIDENCE
        && should_replace_skill(draft, best)
    {
        return SkillLifecycleDecision::Replace { target: best.clone() };
    }
    if *overlap >= MERGE_OVERLAP_THRESHOLD {
        return SkillLifecycleDecision::Merge { target: best.clone() };
    }
    SkillLifecycleDecision::Create
}

/// Replace 的附加条件（状态/置信度差/内容增量三选一满足）。
fn should_replace_skill(draft: &LearnedSkillDraft, target: &ExistingSkill) -> bool {
    if matches!(target.status.as_deref(), Some("superseded") | Some("archived")) {
        return true;
    }
    let target_conf = target
        .confidence
        .unwrap_or(REPLACE_DEFAULT_TARGET_CONFIDENCE);
    if draft.confidence - target_conf >= REPLACE_MIN_CONFIDENCE_GAP {
        return true;
    }
    draft.content.chars().count()
        > target.content.chars().count() + REPLACE_CONTENT_GAP_CHARS
}

/// Merge 执行：向目标目录写旁路补丁，不修改目标 SKILL.md。
pub fn write_merge_patch(
    target: &ExistingSkill,
    draft: &LearnedSkillDraft,
) -> std::io::Result<PathBuf> {
    let patch = build_merge_patch(draft);
    let dir = Path::new(&target.path)
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "skill path has no parent"))?;
    let patch_path = dir.join("learned-skill.patch.md");
    std::fs::write(&patch_path, patch)?;
    Ok(patch_path)
}

fn build_merge_patch(draft: &LearnedSkillDraft) -> String {
    [
        "# Learned Skill Merge Patch".to_string(),
        String::new(),
        format!("Target learned skill: {}", draft.name),
        format!("Confidence: {}", draft.confidence),
        String::new(),
        "## Suggested additions".to_string(),
        String::new(),
        draft.content.clone(),
    ]
    .join("\n")
}

/// 归档结果。
#[derive(Debug)]
pub struct ArchiveOutcome {
    pub archived_path: PathBuf,
    pub manifest_path: PathBuf,
}

/// 归档旧 skill：目录 rename 到同级 `.archive/<name>-<ts>/`，并在归档目录内写
/// replacement-manifest.json（recoverable=true，可恢复）。
pub fn archive_skill(
    target: &ExistingSkill,
    reason: &str,
    replacement: Option<(&str, &Path)>,
) -> std::io::Result<ArchiveOutcome> {
    let skill_dir = Path::new(&target.path)
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "skill path has no parent"))?;
    let base = skill_dir
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "skill dir has no parent"))?;
    let archive_root = base.join(".archive");
    std::fs::create_dir_all(&archive_root)?;
    let dir_name = skill_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| target.name.clone());
    let archived_path = archive_root.join(format!("{}-{}", dir_name, timestamp_now()));
    std::fs::rename(skill_dir, &archived_path)?;

    let manifest = serde_json::json!({
        "oldSkill": target.name,
        "oldPath": target.path,
        "newSkill": replacement.map(|(name, _)| name),
        "newPath": replacement.map(|(_, path)| path.to_string_lossy()),
        "action": "archive",
        "reason": reason,
        "replacedAt": timestamp_now_iso(),
        "recoverable": true,
    });
    let manifest_path = archived_path.join("replacement-manifest.json");
    std::fs::write(&manifest_path, format!("{}\n", serde_json::to_string_pretty(&manifest)?))?;
    Ok(ArchiveOutcome { archived_path, manifest_path })
}

/// 执行决策（create/merge/replace 分支）。
pub fn apply_skill_lifecycle(
    decision: SkillLifecycleDecision,
    draft: &LearnedSkillDraft,
) -> std::io::Result<ApplyOutcome> {
    match decision {
        SkillLifecycleDecision::Create => Ok(ApplyOutcome {
            active_path: Some(crate::generator::write_learned_skill(draft)?),
            ..ApplyOutcome::default()
        }),
        SkillLifecycleDecision::Merge { target } => {
            if !target.is_skill_learning_generated {
                tracing::warn!("skill-learning: skip user-authored skill: {}", target.path);
                return Ok(ApplyOutcome::default());
            }
            Ok(ApplyOutcome {
                patch_path: Some(write_merge_patch(&target, draft)?),
                ..ApplyOutcome::default()
            })
        }
        SkillLifecycleDecision::Replace { target } => {
            if !target.is_skill_learning_generated {
                tracing::warn!("skill-learning: skip user-authored skill: {}", target.path);
                return Ok(ApplyOutcome::default());
            }
            // 先归档旧 skill 再写新（确保两者不会同时处于 active 状态被索引观察到）。
            let new_path = Path::new(&draft.output_path).join("SKILL.md");
            let reason = "New learned skill has high overlap and higher confidence.";
            let archived = archive_skill(&target, reason, Some((&draft.name, &new_path)))?;
            let active_path = crate::generator::write_learned_skill(draft)?;
            Ok(ApplyOutcome {
                active_path: Some(active_path),
                archived_path: Some(archived.archived_path),
                manifest_path: Some(archived.manifest_path),
                ..ApplyOutcome::default()
            })
        }
        SkillLifecycleDecision::Skip => Ok(ApplyOutcome::default()),
    }
}

/// 判断 content 是否由 skill-learning 生成（仅检查 YAML frontmatter 块内的 origin 行）。
pub fn is_skill_learning_generated(content: &str) -> bool {
    frontmatter_field(content, "origin")
        .is_some_and(|v| v == "skill-learning")
}

/// 解析 YAML frontmatter 块（content 必须以 `---` 行开头；
/// 限定解析范围，正文中的 `origin: skill-learning` 不会被误认）。
fn parse_frontmatter(content: &str) -> Option<&str> {
    let rest = content.strip_prefix("---")?;
    let rest = rest.strip_prefix('\r').unwrap_or(rest).strip_prefix('\n')?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

fn frontmatter_field(content: &str, key: &str) -> Option<String> {
    let fm = parse_frontmatter(content)?;
    let prefix = format!("{key}:");
    for line in fm.lines() {
        let trimmed = line.trim_start();
        let Some(value) = trimmed.strip_prefix(&prefix) else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim();
        if value.is_empty() {
            return None;
        }
        return Some(value.to_string());
    }
    None
}

fn draft_terms(draft: &LearnedSkillDraft) -> HashSet<String> {
    tokenize(&format!("{} {} {}", draft.name, draft.description, draft.content))
}

fn skill_terms(skill: &ExistingSkill) -> HashSet<String> {
    tokenize(&format!("{} {} {}", skill.name, skill.description, skill.content))
}

fn tokenize(content: &str) -> HashSet<String> {
    content
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.len() > 2)
        .map(std::string::ToString::to_string)
        .collect()
}

/// ISO 时间戳，`:`/`.` 替换为 `-`（归档目录命名安全字符）。
fn timestamp_now() -> String {
    timestamp_now_iso().replace([':', '.'], "-")
}

pub(crate) fn timestamp_now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::instinct::unix_to_iso(secs)
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
