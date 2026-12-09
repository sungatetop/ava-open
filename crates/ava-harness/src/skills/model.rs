//! `model` — Skill 数据模型与 SKILL.md 解析。
//!
//! 渐进式披露：会话开始时只注入目录（name + description）；完整指令（body）
//! 通过 `Skill` 工具按需展开。

use std::path::Path;

use serde::Serialize;

/// 一个技能。
#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// 可选的适用时机说明（frontmatter `when-to-use`；
    /// 缺省空串。主要供检索打分使用，见 [`crate::search`]）。
    pub when_to_use: String,
    /// 完整指令（body）—— 按需加载。
    pub instructions: String,
    /// 技能目录路径（资源相对解析基准）。
    pub path: String,
    /// 允许的工具（空 = 全部）。
    pub allowed_tools: Vec<String>,
    /// 执行上下文（frontmatter `context` 键）：`fork` = 派生子 agent 执行，
    /// 其余 = 默认（inline 展开指令）。
    pub context: SkillContext,
    /// frontmatter `hooks:` 块声明的生命周期钩子（
    /// 运行时作用域由引擎装配，见 project_rules / 会话装配点）。
    pub hooks: crate::hooks::HooksConfig,
}

/// 技能执行上下文。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillContext {
    /// 默认：指令注入当前上下文。
    Inline,
    /// 派生子 agent 在隔离上下文执行（frontmatter `context: fork`）。
    Fork,
}

/// 技能目录项（仅 name + description，供会话开始注入）。
#[derive(Debug, Clone, Serialize)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
}

/// 解析单个 SKILL.md（frontmatter + body）。
///
/// `name` 缺省取父目录名；`description` 缺省为空；`allowed-tools` / `allowed_tools`
/// 为逗号分隔的工具名列表。
pub fn parse_skill(md: &Path) -> Option<Skill> {
    let text = match std::fs::read_to_string(md) {
        Ok(t) => t,
        Err(_) => return None,
    };
    // 去掉 UTF-8 BOM（Windows 编辑器常见），否则 frontmatter 的 `---` 前缀匹配失败。
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let mut name = md.parent()?.file_name()?.to_string_lossy().to_string();
    let mut description = String::new();
    let mut when_to_use = String::new();
    let mut allowed_tools: Vec<String> = Vec::new();
    let mut context = SkillContext::Inline;
    let mut hooks = crate::hooks::HooksConfig::default();
    let mut body = text.to_string();

    if let Some(rest) = text.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let end = end + 3;
            let frontmatter = &rest[..end];
            // `end` 基于 `rest`（已去掉前导 `---`）的索引，而 body 需从完整 `text` 的
            // 对应偏移切片，故此处用 `text[end + 4..]`（对齐原语义，避免多切 3 字符）。
            body = text[end + 4..].trim_start().to_string();
            // 解析 frontmatter `hooks:` 块（YAML 嵌套结构，无法用逐行 key:value 解析器处理）。
            // `frontmatter` 切片因 body 偏移计算以 `\n--`（闭合分隔符截去最后一杠）结尾，
            // 剥离该闭合分隔符后再交给 YAML 解析器。
            let fm_yaml = frontmatter
                .strip_suffix("\n---")
                .or_else(|| frontmatter.strip_suffix("\n--"))
                .unwrap_or(frontmatter);
            hooks = crate::hooks::parse_frontmatter_hooks(fm_yaml);
            for line in frontmatter.lines() {
                if !line.contains(':') {
                    continue;
                }
                let (k, v) = line.split_once(':').unwrap_or(("", ""));
                let (key, value) = (k.trim().to_ascii_lowercase(), v.trim().trim_matches('"').trim_matches('\''));
                match key.as_str() {
                    "name" if !value.is_empty() => name = value.to_string(),
                    "description" => description = value.to_string(),
                    "when-to-use" | "when_to_use" => when_to_use = value.to_string(),
                    "allowed-tools" | "allowed_tools" => {
                        allowed_tools = value
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    "context" if value.eq_ignore_ascii_case("fork") => context = SkillContext::Fork,
                    _ => {}
                }
            }
        }
    }

    if name.is_empty() {
        return None;
    }
    Some(Skill {
        name,
        description,
        when_to_use,
        instructions: body.trim().to_string(),
        path: md.parent()?.to_string_lossy().to_string(),
        allowed_tools,
        context,
        hooks,
    })
}

/// 技能目录单条描述硬上限（字符数）。
/// 目录仅供发现，完整指令由 `Skill` 工具按需展开，冗长描述只是浪费上下文。
pub const MAX_LISTING_DESC_CHARS: usize = 1536;

/// 技能目录默认字符预算：上下文窗口的 1%（200k tokens × 4 chars/token）。
pub const DEFAULT_CATALOG_CHAR_BUDGET: usize = 8_000;

/// 均摊预算下描述的最小长度：低于该值退化为仅列名字（名字都不够放时描述已无信息量）。
const MIN_DESC_LENGTH: usize = 20;

/// 生成目录文本（注入系统提示；无技能时返回空串）。
///
/// `allowed` 用于按白名单过滤（如会话级禁用）。默认预算见
/// [`DEFAULT_CATALOG_CHAR_BUDGET`]，需自定义预算用 [`skill_catalog_within_budget`]。
pub fn skill_catalog_text(
    entries: &[SkillEntry],
    allowed: Option<&std::collections::HashSet<String>>,
) -> String {
    skill_catalog_within_budget(entries, allowed, DEFAULT_CATALOG_CHAR_BUDGET)
}

/// 带字符预算的目录文本：
/// 完整描述优先整体放行；超预算时按条目均摊截断描述；预算极端不足时仅列名字。
pub fn skill_catalog_within_budget(
    entries: &[SkillEntry],
    allowed: Option<&std::collections::HashSet<String>>,
    char_budget: usize,
) -> String {
    let catalog: Vec<&SkillEntry> = entries
        .iter()
        .filter(|e| allowed.map(|a| a.contains(&e.name)).unwrap_or(true))
        .collect();
    if catalog.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "Available skills — invoke the Skill tool with one's name to expand its full instructions when it's relevant to the task:"
            .to_string(),
    ];
    lines.extend(catalog_listing(&catalog, char_budget));
    lines.join("\n")
}

/// 单条目文本 `- name: description`，描述超上限时截断。
fn catalog_entry_text(entry: &SkillEntry) -> String {
    format!("- {}: {}", entry.name, truncate_chars(&entry.description, MAX_LISTING_DESC_CHARS))
}

/// 按预算渲染条目列表：完整优先 → 均摊截断描述 → 仅名字（三级降级）。
fn catalog_listing(catalog: &[&SkillEntry], budget: usize) -> Vec<String> {
    let full: Vec<String> = catalog.iter().map(|e| catalog_entry_text(e)).collect();
    let total: usize =
        full.iter().map(|t| t.chars().count()).sum::<usize>() + catalog.len().saturating_sub(1);
    if total <= budget {
        return full;
    }
    // 名字固定开销：`- ` 前缀 + `: ` 分隔 = 4 字符/条目，另计条目间换行。
    let name_overhead: usize = catalog.iter().map(|e| e.name.chars().count() + 4).sum::<usize>()
        + catalog.len().saturating_sub(1);
    let max_desc = budget.saturating_sub(name_overhead) / catalog.len();
    if max_desc < MIN_DESC_LENGTH {
        return catalog.iter().map(|e| format!("- {}", e.name)).collect();
    }
    catalog
        .iter()
        .map(|e| format!("- {}: {}", e.name, truncate_chars(&e.description, max_desc)))
        .collect()
}

/// 按字符数截断（多字节安全），超长以 `…` 结尾。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}\u{2026}")
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
