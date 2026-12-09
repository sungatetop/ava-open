//! 生成器：由 instincts 生成 SKILL.md 草稿。

use std::path::PathBuf;

use crate::lifecycle::ExistingSkill;
use crate::policy::{build_learned_skill_name, normalize_skill_name};
use crate::types::{Instinct, LearnedAgentDraft, LearnedSkillDraft, SkillLearningScope};

const MAX_EVIDENCE_LINES: usize = 20;
/// 重叠 ≥0.8 视为同一模式的重复 skill → 追加证据而非新建。
pub const DUPLICATE_SKILL_OVERLAP_THRESHOLD: f64 = 0.8;
/// 每次追加的证据行上限。
const MAX_EVIDENCE_LINES_PER_APPEND: usize = 20;
/// skill 文件大小上限（字节）。
const MAX_SKILL_FILE_BYTES: usize = 50_000;

/// 生成 skill 草稿。
pub fn generate_skill_draft(
    instincts: &[Instinct],
    cwd: Option<&str>,
    scope: SkillLearningScope,
) -> LearnedSkillDraft {
    if instincts.is_empty() {
        panic!("Cannot generate a skill draft without instincts");
    }
    let name = build_learned_skill_name(instincts);
    let confidence = average(instincts);
    let description = build_description(instincts);
    let output_path = get_learned_skill_path(&name, scope, cwd);
    let content = build_skill_content(&name, &description, confidence, instincts);
    LearnedSkillDraft {
        name,
        description,
        scope,
        source_instinct_ids: instincts.iter().map(|i| i.id.clone()).collect(),
        confidence: (confidence * 100.0).round() / 100.0,
        content,
        output_path: output_path.to_string_lossy().to_string(),
    }
}

/// 计算 SKILL.md 输出路径（对齐 `ava-skills` 约定）。
pub fn get_learned_skill_path(
    name: &str,
    scope: SkillLearningScope,
    cwd: Option<&str>,
) -> PathBuf {
    let name = normalize_skill_name(name);
    match scope {
        SkillLearningScope::Project => {
            let base = cwd.unwrap_or(".");
            PathBuf::from(base).join(".ava").join("skills").join(name)
        }
        SkillLearningScope::Global => {
            crate::observation::data_dir().join("skills").join(name)
        }
    }
}

/// 写入 SKILL.md。
pub fn write_learned_skill(draft: &LearnedSkillDraft) -> std::io::Result<PathBuf> {
    let dir = PathBuf::from(&draft.output_path);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("SKILL.md");
    std::fs::write(&file, &draft.content)?;
    Ok(file)
}

/// agent 专名停用词（debug/investigate/research
/// 为 agent 目标的触发词，须排除出名称）。
const AGENT_NAME_STOP_WORDS: &[&str] = &[
    "when", "with", "this", "that", "user", "asks", "for", "the", "and", "debug", "investigate",
    "research",
];

/// 生成 agent 草稿。
pub fn generate_agent_draft(
    instincts: &[Instinct],
    cwd: Option<&str>,
    scope: SkillLearningScope,
) -> LearnedAgentDraft {
    if instincts.is_empty() {
        panic!("Cannot generate an agent draft without instincts");
    }
    let name = build_agent_name(instincts);
    let confidence = average(instincts);
    let description = build_agent_description(instincts);
    let output_path = get_learned_agent_path(scope, cwd);
    let content = build_agent_content(&name, &description, confidence, instincts);
    LearnedAgentDraft {
        name,
        description,
        scope,
        source_instinct_ids: instincts.iter().map(|i| i.id.clone()).collect(),
        confidence: (confidence * 100.0).round() / 100.0,
        content,
        output_path: output_path.to_string_lossy().to_string(),
    }
}

/// 计算 agents 输出目录（项目级 `<cwd>/.ava/agents`，
/// 全局 `data_dir()/agents`；agent 为扁平 `<name>.md` 布局，区别于 skill 的
/// `<name>/SKILL.md`）。
pub fn get_learned_agent_path(scope: SkillLearningScope, cwd: Option<&str>) -> PathBuf {
    match scope {
        SkillLearningScope::Project => {
            let base = cwd.unwrap_or(".");
            PathBuf::from(base).join(".ava").join("agents")
        }
        SkillLearningScope::Global => crate::observation::data_dir().join("agents"),
    }
}

/// 写入 learned agent（`<name>.md`；同名已存在则跳过）。
pub fn write_learned_agent(draft: &LearnedAgentDraft) -> std::io::Result<PathBuf> {
    let dir = PathBuf::from(&draft.output_path);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{}.md", draft.name));
    if file.is_file() {
        return Ok(file);
    }
    std::fs::write(&file, &draft.content)?;
    Ok(file)
}

/// agent 名：`learned-agent-<词...>`（最多 4 词，停用词排除；
/// 无有效词时归一化结果即 `learned-agent`）。
fn build_agent_name(instincts: &[Instinct]) -> String {
    let words = extract_agent_name_words(instincts, 4);
    normalize_skill_name(&format!("learned-agent-{}", words.join("-")))
}

/// 描述：首条 trigger 压缩空白后取 120 字符。
fn build_agent_description(instincts: &[Instinct]) -> String {
    let trigger = instincts
        .first()
        .map(|i| i.trigger.clone())
        .unwrap_or_else(|| "Run the learned multi-step workflow".to_string());
    let short: String = trigger.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = short.chars().take(120).collect();
    if short.is_empty() {
        "Run the learned multi-step workflow".to_string()
    } else {
        short
    }
}

/// 提取名称词（>2 字符、停用词与重复排除、上限 max）。
fn extract_agent_name_words(instincts: &[Instinct], max: usize) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for instinct in instincts {
        for token in format!("{} {}", instinct.trigger, instinct.action)
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
        {
            if token.len() > 2
                && !AGENT_NAME_STOP_WORDS.contains(&token)
                && !words.contains(&token.to_string())
            {
                words.push(token.to_string());
            }
            if words.len() >= max {
                return words;
            }
        }
    }
    words
}

/// agent 文件内容：frontmatter（name/description/origin/confidence/evolved_from）+
/// `You are the <name> learned agent.` + Triggers / Playbook / Evidence（≤20 行）。
fn build_agent_content(
    name: &str,
    description: &str,
    confidence: f64,
    instincts: &[Instinct],
) -> String {
    let evolved: Vec<String> = instincts.iter().map(|i| format!("{:?}", i.id)).collect();
    let mut lines = Vec::new();
    lines.push("---".to_string());
    lines.push(format!("name: {name}"));
    lines.push(format!("description: {description:?}"));
    lines.push("origin: skill-learning".to_string());
    lines.push(format!("confidence: {}", (confidence * 100.0).round() / 100.0));
    lines.push(format!("evolved_from: [{}]", evolved.join(", ")));
    lines.push("---".to_string());
    lines.push(String::new());
    lines.push(format!("You are the {name} learned agent."));
    lines.push(String::new());
    lines.push("## Triggers".to_string());
    lines.push(String::new());
    for i in instincts {
        lines.push(format!("- {}", i.trigger));
    }
    lines.push(String::new());
    lines.push("## Playbook".to_string());
    lines.push(String::new());
    for i in instincts {
        lines.push(format!("- {}", i.action));
    }
    lines.push(String::new());
    lines.push("## Evidence".to_string());
    lines.push(String::new());
    let mut evidence_count = 0;
    for i in instincts {
        for e in &i.evidence {
            if evidence_count >= MAX_EVIDENCE_LINES {
                break;
            }
            lines.push(format!("- {e}"));
            evidence_count += 1;
        }
        if evidence_count >= MAX_EVIDENCE_LINES {
            break;
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

/// 向既有 skill 追加 `## Learned evidence (<ts>)` 块：
/// 文件已达 50KB 上限时跳过；每次最多 20 条证据，超出部分记 omitted 行；
/// 合并后超上限时按字节截断（向下取整到 UTF-8 字符边界）。
pub fn append_instinct_evidence(
    target: &ExistingSkill,
    instincts: &[Instinct],
) -> std::io::Result<PathBuf> {
    let path = PathBuf::from(&target.path);
    let existing = std::fs::read_to_string(&path).unwrap_or_else(|_| target.content.clone());
    if existing.len() >= MAX_SKILL_FILE_BYTES {
        return Ok(path);
    }
    let all_evidence: Vec<String> = instincts
        .iter()
        .flat_map(|i| i.evidence.iter().map(|e| format!("- {e}")))
        .collect();
    let mut lines: Vec<String> = all_evidence
        .iter()
        .take(MAX_EVIDENCE_LINES_PER_APPEND)
        .cloned()
        .collect();
    if lines.len() < all_evidence.len() {
        let omitted = all_evidence.len() - lines.len();
        lines.push(format!("- [... {omitted} more evidence entries omitted]"));
    }
    let mut block = vec![
        String::new(),
        format!(
            "## Learned evidence ({})",
            crate::lifecycle::timestamp_now_iso()
        ),
        String::new(),
    ];
    block.extend(lines);
    block.push(String::new());
    let block = block.join("\n");
    let merged = if existing.ends_with('\n') {
        format!("{existing}{block}")
    } else {
        format!("{existing}\n{block}")
    };
    let merged = truncate_to_byte_cap(&merged, MAX_SKILL_FILE_BYTES);
    std::fs::write(&path, merged)?;
    Ok(path)
}

/// 截断到字节上限（向下取整到 UTF-8 字符边界，避免多字节字符被切断 panic）。
fn truncate_to_byte_cap(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut idx = max;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

fn build_description(instincts: &[Instinct]) -> String {
    let action = instincts
        .first()
        .map(|i| i.action.clone())
        .unwrap_or_else(|| "Apply a learned project pattern".to_string());
    let short: String = action.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = short.chars().take(120).collect();
    if short.is_empty() {
        "Apply learned project patterns".to_string()
    } else {
        short
    }
}

fn build_skill_content(
    name: &str,
    description: &str,
    confidence: f64,
    instincts: &[Instinct],
) -> String {
    let evolved: Vec<String> = instincts.iter().map(|i| i.id.clone()).collect();
    let mut lines = Vec::new();
    lines.push("---".to_string());
    lines.push(format!("name: {name}"));
    lines.push(format!("description: {description:?}"));
    lines.push("origin: skill-learning".to_string());
    lines.push(format!("confidence: {}", (confidence * 100.0).round() / 100.0));
    lines.push(format!("evolved_from: [{}]", evolved.join(", ")));
    lines.push("---".to_string());
    lines.push(String::new());
    lines.push(format!("# {}", title_case(name)));
    lines.push(String::new());
    lines.push("## Trigger".to_string());
    lines.push(String::new());
    for i in instincts {
        lines.push(format!("- {}", i.trigger));
    }
    lines.push(String::new());
    lines.push("## Action".to_string());
    lines.push(String::new());
    for i in instincts {
        lines.push(format!("- {}", i.action));
    }
    lines.push(String::new());
    lines.push("## Evidence".to_string());
    lines.push(String::new());
    let mut evidence_count = 0;
    for i in instincts {
        for e in &i.evidence {
            if evidence_count >= MAX_EVIDENCE_LINES {
                break;
            }
            lines.push(format!("- {e}"));
            evidence_count += 1;
        }
        if evidence_count >= MAX_EVIDENCE_LINES {
            break;
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn average(instincts: &[Instinct]) -> f64 {
    instincts.iter().map(|i| i.confidence).sum::<f64>() / instincts.len() as f64
}

fn title_case(value: &str) -> String {
    value
        .split('-')
        .filter(|s| !s.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut s = first.to_uppercase().collect::<String>();
                    s.push_str(chars.as_str());
                    s
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "generator_tests.rs"]
mod tests;
