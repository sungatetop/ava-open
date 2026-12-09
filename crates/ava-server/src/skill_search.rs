//! skill search 主动发现（对齐 claude-code `skillSearch/prefetch.ts` + 渲染语义）。
//!
//! 链路：`start_run`（`RunSource::User`）同步检索（TF-IDF，见 `ava_harness::skills::search`）
//! → 启用门控过滤 → 会话去重（bounded FIFO，对齐 TS `discoveredThisSession`）
//! → 自动加载（score ≥ 0.30 按序取前 2 个，读 SKILL.md 正文 ≤12000 chars，失败
//! 降级推荐列表）→ 组装发现文本并入 `RunInput.meta_contexts`（label
//! `skill_discovery`），以独立 user 消息先行注入。
//!
//! 开关对齐 skill-learning 模式（默认开 + env 逃生舱 + app_settings 实时读取）：
//! - app_settings `skillLearning.skill_search_enabled`（设置页，新会话生效）；
//! - `AVA_SKILL_SEARCH_DISABLE`（强制关，优先级最高）/ `AVA_SKILL_SEARCH_ENABLE`
//!   （强制开）环境变量覆盖。
//!
//! 与 TS 的差异（设计决策 D-C/D-I，见 `docs/design/skill-search-alignment-plan.md`）：
//! ava 检索为纯内存同步计算（<1ms），无 turn-zero / inter-turn 异步分流——每个
//! user run 等价 trigger=user_input 的 inter-turn 语义（按去重过滤后注入）；
//! skill gap 记录（M3）暂不挂接。

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use ava_harness::skills::manager::SkillLoader;
use ava_harness::skills::tool::AllowGate;
use ava_harness::skills::{search_skills, SearchResult, DEFAULT_SEARCH_LIMIT};

use crate::app_settings::AppSettings;

/// 自动加载最低分（对齐 TS `AUTO_LOAD_MIN_SCORE`）。
const AUTO_LOAD_MIN_SCORE: f64 = 0.30;
/// 单次自动加载上限（对齐 TS `AUTO_LOAD_LIMIT`）。
const AUTO_LOAD_LIMIT: usize = 2;
/// 自动加载正文截断字符数（对齐 TS `AUTO_LOAD_MAX_CHARS`）。
const AUTO_LOAD_MAX_CHARS: usize = 12_000;
/// 会话去重集合上限（对齐 TS `SESSION_TRACKING_MAX`）。
const SESSION_TRACKING_MAX: usize = 1000;
/// 超限裁剪后保留数（对齐 TS `SESSION_TRACKING_TRIM_TO`）。
const SESSION_TRACKING_TRIM_TO: usize = 750;

/// skill search 总开关（注入路径与 HTTP 端点共用；默认开）。
///
/// env 逃生舱优先（DISABLE 强制关 > ENABLE 强制开），否则实时读取
/// app_settings `skillLearning.skill_search_enabled`。
pub fn search_enabled(settings: &AppSettings) -> bool {
    if std::env::var_os("AVA_SKILL_SEARCH_DISABLE").is_some() {
        return false;
    }
    if std::env::var_os("AVA_SKILL_SEARCH_ENABLE").is_some() {
        return true;
    }
    settings
        .skill_learning()
        .get("skill_search_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// skill search 装配设置（server 启动时解析一次，每会话经 [`Self::for_session`]
/// 消费；模式对齐 [`crate::skill_learning::SkillLearningSettings`]）。
#[derive(Clone)]
pub struct SkillSearchSettings {
    /// app-settings 句柄：开关实时读取（设置页切换即刻对新会话生效）。
    settings: AppSettings,
    /// 技能目录扫描器（与 SkillsManager / Skill 工具共享同一实例）。
    loader: Arc<Mutex<SkillLoader>>,
    /// 实时启用门控（禁用技能不进入发现结果，与目录注入 / Skill 工具同语义）。
    gate: AllowGate,
}

impl SkillSearchSettings {
    pub fn new(settings: AppSettings, loader: Arc<Mutex<SkillLoader>>, gate: AllowGate) -> Self {
        Self {
            settings,
            loader,
            gate,
        }
    }

    /// 运行时开关（实时读取 app-settings + 逃生舱环境变量）。
    fn enabled(&self) -> bool {
        search_enabled(&self.settings)
    }

    /// 每会话构造发现器（去重状态会话隔离）；开关关闭 → `None`（零开销）。
    pub fn for_session(&self) -> Option<Arc<SkillDiscovery>> {
        if !self.enabled() {
            return None;
        }
        Some(Arc::new(SkillDiscovery::new(self.clone())))
    }
}

/// 会话级 skill 发现器：去重状态 + 检索 + 自动加载 + 渲染。
///
/// 去重集合随会话句柄存活（进程重启 / 会话重载后重置，与 TS CLI 进程内
/// memoization 同 degraded 语义：最坏重复注入一次，不会漏注入）。
pub struct SkillDiscovery {
    settings: SkillSearchSettings,
    /// 本会话已注入的技能名（插入序 FIFO，bounded 1000→750，对齐 TS）。
    discovered: Mutex<Vec<String>>,
}

impl SkillDiscovery {
    pub fn new(settings: SkillSearchSettings) -> Self {
        Self {
            settings,
            discovered: Mutex::new(Vec::new()),
        }
    }

    /// 用户输入 → 发现文本；`None` = 无注入（空输入 / 无技能 / 无新结果）。
    ///
    /// 同步纯内存计算（索引重建 + 余弦 <1ms），无 IO 阻塞点（正文已在 loader
    /// 内存中）。
    pub fn discovery_text(&self, input_text: &str) -> Option<String> {
        if input_text.trim().is_empty() {
            return None;
        }
        // 检索：锁内建索引后立即释放——allow_gate 闭包内部会再取同一把锁，
        // std Mutex 不可重入，不能跨 gate 调用持有。
        let index = {
            let loader = self
                .settings
                .loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            loader.search_index()
        };
        if index.is_empty() {
            return None;
        }
        let results = search_skills(input_text, &index, DEFAULT_SEARCH_LIMIT);
        // 启用门控过滤（禁用技能不注入，与目录注入 / Skill 工具实时门控同语义）。
        let results: Vec<SearchResult> = match &self.settings.gate {
            Some(gate) => {
                let allowed = gate();
                results
                    .into_iter()
                    .filter(|r| allowed.contains(&r.name))
                    .collect()
            }
            None => results,
        };
        if results.is_empty() {
            return None;
        }
        // 会话去重（D-I）：过滤本会话已注入过的技能，新结果全部标记
        // （对齐 TS inter-turn 语义：先过滤后标记，bounded FIFO 裁剪）。
        let mut discovered = self
            .discovered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let fresh: Vec<SearchResult> = results
            .into_iter()
            .filter(|r| !discovered.contains(&r.name))
            .collect();
        if fresh.is_empty() {
            return None;
        }
        for r in &fresh {
            discovered.push(r.name.clone());
        }
        if discovered.len() > SESSION_TRACKING_MAX {
            let excess = discovered.len() - SESSION_TRACKING_TRIM_TO;
            discovered.drain(..excess);
        }
        drop(discovered);

        // 自动加载：score ≥ 阈值按序取前 N 个（正文常驻内存，读正文必然成功；
        // 候选缺失时降级推荐列表，对齐 TS enrichResultsForAutoLoad 的失败分支）。
        let mut loaded_count = 0usize;
        let mut loaded_sections: Vec<String> = Vec::new();
        let mut recommended: Vec<String> = Vec::new();
        for r in &fresh {
            let skill = if loaded_count < AUTO_LOAD_LIMIT && r.score >= AUTO_LOAD_MIN_SCORE {
                self.settings
                    .loader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&r.name)
                    .cloned()
            } else {
                None
            };
            match skill {
                Some(skill) => {
                    loaded_count += 1;
                    let path = std::path::Path::new(&skill.path)
                        .join("SKILL.md")
                        .to_string_lossy()
                        .into_owned();
                    let content: String = skill
                        .instructions
                        .chars()
                        .take(AUTO_LOAD_MAX_CHARS)
                        .collect();
                    let name = r.name.as_str();
                    loaded_sections.push(format!(
                        "<command-name>{name}</command-name>\n<loaded-skill name=\"{name}\" path=\"{path}\">\n{content}\n</loaded-skill>"
                    ));
                }
                None => {
                    let name = r.name.as_str();
                    let description = r.description.as_str();
                    recommended.push(format!("- {name}: {description}"));
                }
            }
        }

        // 渲染（对齐 TS messages.ts skill_discovery 两段式文案）。
        let mut parts: Vec<String> = Vec::new();
        if !loaded_sections.is_empty() {
            parts.push(format!(
                "The following skills are auto-loaded for this task. Apply their instructions now; do not call Skill(\"<name>\") again for these loaded skills.\n\n{}",
                loaded_sections.join("\n\n")
            ));
        }
        if !recommended.is_empty() {
            parts.push(format!(
                "Additional relevant skills were found but not auto-loaded:\n\n{}\n\nInvoke via Skill(\"<name>\") only if you need their complete instructions.",
                recommended.join("\n")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

#[cfg(test)]
#[path = "skill_search_tests.rs"]
mod tests;
