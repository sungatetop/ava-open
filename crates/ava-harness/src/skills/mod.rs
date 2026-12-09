//! `skills` — 技能子系统（SKILL.md 技能的发现、管理、检索与工具面）（收敛自 ava-skills）。
//!
//! 一个 skill 是一个包含 `SKILL.md` 的目录（YAML frontmatter + 正文）：
//! - YAML frontmatter：`name` / `description` / `allowed-tools`（可选）。
//! - 正文（body）：完整指令，按需加载（渐进式披露）。
//!
//! 本模块划分为三个职责：
//! - [`model`]：`Skill` 数据模型 + `parse_skill`（解析 SKILL.md）。
//! - [`manager`]：技能的**管理**——`SkillLoader`（发现/扫描/目录）与 `SkillStore`（CRUD、scope、enable/disable）。
//! - [`tool`]：技能的**工具面**——单个 `Skill` 工具（按名执行技能）。
//!
//! 目录位置：
//! - 项目级：`<workspace>/.ava/skills/<name>/SKILL.md`
//! - 用户级：`<data_dir>/skills/<name>/SKILL.md`

pub mod import;
pub mod manager;
pub mod model;
pub mod search;
pub mod selection;
pub mod tool;

pub use import::{ImportedSkill, extract_skill_zip};
pub use manager::{SkillLoader, SkillStore};
pub use model::{
    Skill, SkillContext, SkillEntry, skill_catalog_text, skill_catalog_within_budget,
};
pub use search::{
    DEFAULT_SEARCH_LIMIT, SearchResult, SkillIndexEntry, build_skill_index, search_skills,
    tokenize, tokenize_and_stem,
};
pub use selection::{
    collect_explicit_skill_mentions, detect_implicit_skill_invocation, MentionKind, SkillMention,
};
pub use tool::{
    AllowGate, DISCOVER_SKILLS_TOOL_NAME, DiscoverSkillsTool, SKILL_TOOL_NAME, SkillTool,
    skill_tools,
};
