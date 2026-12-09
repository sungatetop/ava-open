//! 运行时调度器（引擎无关）：观察落盘 → turn 级调度 → 分析 → upsert → 进化生成。
//!
//! 供 `ava-server` / `ava-cli` 的 `SessionObserver` 适配器复用。本 crate 不得依赖
//! 业务层（ava-server），端口实现与开关门控归业务层适配器。

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::evolution::{cluster_instincts, generate_agent_candidates, EvolutionTarget};
use crate::generator::{
    append_instinct_evidence, generate_skill_draft, write_learned_agent,
    DUPLICATE_SKILL_OVERLAP_THRESHOLD,
};
use crate::instinct_store::{
    decay_instinct_confidence, load_instincts, prune_pending_instincts, upsert_candidate,
    InstinctStoreOptions,
};
use crate::lifecycle::{
    apply_skill_lifecycle, compare_existing_artifacts, decide_skill_lifecycle, text_overlap,
    CREATE_OVERLAP_THRESHOLD, ExistingSkill, SkillLifecycleDecision,
};
use crate::observation::{
    append_observation, data_dir, filter_after_watermark, load_analysis_watermark,
    purge_old_observations, read_observations, save_analysis_watermark, ObservationStoreOptions,
};
use crate::policy::should_generate_skill_from_instincts;
use crate::promotion::promote_cross_project;
use crate::types::{
    Instinct, LearnedSkillDraft, ObservationEvent, ObservationOutcome, SkillLearningScope,
    SkillObservation,
};
use crate::{
    analyze_with_active_backend, get_skill_learning_config, heuristic_analyze,
    ObserverBackendContext,
};

/// 已分析观察数上限（超过后裁剪，去重集内存有界）。
const ANALYZED_MAX: usize = 1000;
/// 裁剪后保留数。
const ANALYZED_KEEP: usize = 500;
/// 触发 LLM 分析的最小新观察数（节流阈值）。
const LLM_MIN_OBSERVATIONS: usize = 5;

/// 已分析观察 id 水位（进程内全局：同工作区多会话共享同一观察文件，
/// 保证单进程内每条观察恰好分析一次，避免重复 upsert 抬升置信度）。
/// `Option` 延迟初始化（`HashSet::new` 非 const）。
static ANALYZED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// 观察id进程内序号（与时间戳+进程号组合保证唯一）。
static OBS_SEQ: AtomicU64 = AtomicU64::new(0);

/// 一条待落盘观察的附加字段（`Default` + 覆盖，避免多参辅助函数）。
#[derive(Default)]
pub struct RecordFields {
    pub tool_name: Option<String>,
    pub tool_input: Option<String>,
    pub tool_output: Option<String>,
    pub message_text: Option<String>,
    pub outcome: Option<ObservationOutcome>,
}

/// 调度器（按工作区实例化；线程安全，供多个会话共享）。
pub struct SkillLearningRuntime {
    pub obs_opts: ObservationStoreOptions,
    pub inst_opts: InstinctStoreOptions,
    pub project_id: String,
    pub project_name: String,
    pub cwd: String,
    /// LLM 分析后端是否已装配（业务层启动注册成功后置 true）。
    pub llm_enabled: bool,
    /// 上次 LLM 分析时间（ms）— LLM 专属冷却（heuristic 路径不节流）。
    last_llm_ms: AtomicU64,
}

impl SkillLearningRuntime {
    /// 按项目身份构造（`project_id` 由 `project_context` 身份链解析）。
    pub fn new(
        project_id: String,
        project_name: String,
        cwd: String,
        root_dir: Option<PathBuf>,
        llm_enabled: bool,
    ) -> Self {
        Self {
            obs_opts: ObservationStoreOptions {
                root_dir: root_dir.clone(),
                project_id: Some(project_id.clone()),
                ..Default::default()
            },
            inst_opts: InstinctStoreOptions {
                root_dir,
                project_id: Some(project_id.clone()),
                ..Default::default()
            },
            project_id,
            project_name,
            cwd,
            llm_enabled,
            last_llm_ms: AtomicU64::new(0),
        }
    }

    /// 落盘一条观察（脱敏 + 截断在 crate 内完成；错误仅记日志不外溢）。
    pub fn record(
        &self,
        event: ObservationEvent,
        session_id: &str,
        turn: u64,
        fields: RecordFields,
    ) {
        let id = format!(
            "{}-{}-{}",
            now_ms(),
            std::process::id(),
            OBS_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let obs = SkillObservation {
            id,
            timestamp: now_iso(),
            event,
            session_id: session_id.to_string(),
            project_id: self.project_id.clone(),
            project_name: self.project_name.clone(),
            cwd: self.cwd.clone(),
            tool_name: fields.tool_name,
            tool_input: fields.tool_input,
            tool_output: fields.tool_output,
            message_text: fields.message_text,
            outcome: fields.outcome,
            source: Some("engine".to_string()),
            turn: Some(turn),
            content_hash: None,
        };
        if let Err(e) = append_observation(obs, Some(&self.obs_opts)) {
            tracing::warn!("skill-learning: append observation failed: {e}");
        }
    }

    /// turn 结束调度：新观察（持久化水位 + 进程内水位双重去重）→ 分析 → upsert → 进化生成。
    pub fn schedule(&self) {
        let all = read_observations(Some(&self.obs_opts));
        // 持久化水位：跨进程重启仍只分析未处理观察（进程内 ANALYZED 兜底同进程去重）。
        let watermark = load_analysis_watermark(Some(&self.obs_opts));
        let unanalyzed = filter_after_watermark(all, watermark.as_deref());
        let new_obs: Vec<SkillObservation> = {
            let mut guard = ANALYZED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let seen = guard.get_or_insert_with(HashSet::new);
            let fresh: Vec<SkillObservation> =
                unanalyzed.into_iter().filter(|o| seen.insert(o.id.clone())).collect();
            if seen.len() > ANALYZED_MAX {
                *seen = seen.drain().take(ANALYZED_KEEP).collect();
            }
            fresh
        };
        if new_obs.is_empty() {
            return;
        }
        // LLM 三重门（新观察数 / 冷却；会话上限与熔断在 LlmObserverBackend 内建），
        // 任一门未过直接降级 heuristic（不消耗 LLM 调用）。
        let cfg = get_skill_learning_config();
        let now = now_ms();
        let use_llm = self.llm_enabled
            && new_obs.len() >= LLM_MIN_OBSERVATIONS
            && now.saturating_sub(self.last_llm_ms.load(Ordering::Relaxed)) >= cfg.llm.cooldown_ms;
        let ctx = ObserverBackendContext {
            project_id: Some(self.project_id.clone()),
            project_name: Some(self.project_name.clone()),
        };
        let candidates = if use_llm {
            self.last_llm_ms.store(now, Ordering::Relaxed);
            match analyze_with_active_backend(&new_obs, &ctx) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("skill-learning: llm analyze failed, degrade to heuristic: {e}");
                    heuristic_analyze(&new_obs, None)
                }
            }
        } else {
            heuristic_analyze(&new_obs, None)
        };
        // 分析完成即推进水位（append-only 顺序即时间序，取本批最后一条 id）；
        // upsert 失败仅记日志不回退——回退会导致反复重放分析（LLM 场景代价更高）。
        if let Some(last_id) = new_obs.last().map(|o| o.id.as_str()) {
            if let Err(e) = save_analysis_watermark(last_id, Some(&self.obs_opts)) {
                tracing::warn!("skill-learning: save analysis watermark failed: {e}");
            }
        }
        for candidate in candidates {
            if let Err(e) = upsert_candidate(candidate, Some(&self.inst_opts)) {
                tracing::warn!("skill-learning: upsert instinct failed: {e}");
            }
        }
        self.evolve();
        // 进化末尾自动跨项目晋升（内置幂等，
        // 错误仅记日志不外溢）。
        match promote_cross_project(self.inst_opts.root_dir.as_deref()) {
            Ok(promoted) if promoted.is_empty() => {}
            Ok(promoted) => {
                tracing::debug!("skill-learning: promoted {} instincts to global", promoted.len());
            }
            Err(e) => tracing::warn!("skill-learning: cross-project promotion failed: {e}"),
        }
    }

    /// 进化（按序执行）：
    /// 1) 与既有 skill 重叠 ≥0.8 → 向其追加证据块，不新建；
    /// 2) 同名输出已存在 → 跳过；
    /// 3) 生命周期决策与执行（Create 写入 / Merge 写旁路补丁 / Replace 先归档再写入；
    ///    用户手写 skill 由决策层 Skip 保护）；
    /// 4) agent 产物：与任一既有 agent 重叠 ≥0.18 → 跳过，否则写入 `<cwd>/.ava/agents/<name>.md`
    ///    （command 目标按 D1 决策暂不落盘）。
    ///
    /// 公开供管理端点手动触发（无新观察时仅重跑聚类生成）。
    pub fn evolve(&self) {
        let instincts: Vec<Instinct> =
            load_instincts(Some(&self.inst_opts)).into_iter().map(|s| s.instinct).collect();
        for cluster in cluster_instincts(&instincts) {
            if cluster.target != EvolutionTarget::Skill
                || !should_generate_skill_from_instincts(&cluster.instincts)
            {
                continue;
            }
            let scope = cluster
                .instincts
                .first()
                .map(|i| i.scope)
                .unwrap_or(SkillLearningScope::Project);
            let draft = generate_skill_draft(&cluster.instincts, Some(&self.cwd), scope);
            let existing = scan_existing_skills(&draft);
            // 1) 高重叠去重：追加证据（用户手写 skill 例外，落入下方决策层 Skip 保护）。
            if let Some((target, _)) = compare_existing_artifacts(&draft, &existing)
                .into_iter()
                .next()
                .filter(|(_, overlap)| *overlap >= DUPLICATE_SKILL_OVERLAP_THRESHOLD)
            {
                if target.is_skill_learning_generated {
                    match append_instinct_evidence(&target, &cluster.instincts) {
                        Ok(path) => tracing::info!(
                            path = %path.display(),
                            "skill-learning: evidence appended to existing skill"
                        ),
                        Err(e) => tracing::warn!("skill-learning: append evidence failed: {e}"),
                    }
                    continue;
                }
            }
            // 2) 同名输出已存在 → 跳过（文件存在性检查）。
            if Path::new(&draft.output_path).join("SKILL.md").is_file() {
                tracing::debug!(name = %draft.name, "skill-learning: skip existing output skill");
                continue;
            }
            // 3) 生命周期决策与执行。
            let decision = decide_skill_lifecycle(&draft, &existing);
            if matches!(decision, SkillLifecycleDecision::Skip) {
                tracing::debug!(name = %draft.name, "skill-learning: skip existing user skill");
                continue;
            }
            match apply_skill_lifecycle(decision, &draft) {
                Ok(outcome) => {
                    if let Some(path) = outcome.active_path {
                        tracing::info!(path = %path.display(), "skill-learning: learned skill written");
                    }
                    if let Some(path) = outcome.patch_path {
                        tracing::info!(path = %path.display(), "skill-learning: merge patch written");
                    }
                }
                Err(e) => tracing::warn!("skill-learning: apply lifecycle failed: {e}"),
            }
        }
        // 4) agent 产物（agent 草稿循环）：
        // 与任一既有 agent（项目级 + 全局）重叠 ≥0.18 → 跳过；否则写入
        // （write_learned_agent 内含同名文件存在跳过）。
        for draft in generate_agent_candidates(&instincts, Some(&self.cwd)) {
            let existing = scan_existing_agents(&self.cwd);
            let draft_text = format!("{} {} {}", draft.name, draft.description, draft.content);
            let overlapped = existing.iter().any(|agent| {
                let text = format!("{} {} {}", agent.name, agent.description, agent.content);
                text_overlap(&draft_text, &text) >= CREATE_OVERLAP_THRESHOLD
            });
            if overlapped {
                tracing::debug!(name = %draft.name, "skill-learning: skip overlapping existing agent");
                continue;
            }
            match write_learned_agent(&draft) {
                Ok(path) => {
                    tracing::info!(path = %path.display(), "skill-learning: learned agent written");
                }
                Err(e) => tracing::warn!("skill-learning: write learned agent failed: {e}"),
            }
        }
    }
}

/// 启动维护三件套（fire-and-forget）：
/// 1) instinct 置信度时间衰减；2) 30 天前旧观察清理；3) 长期 pending instinct 清理。
///
/// 任何一步失败仅记日志，不阻断调用方启动。
pub fn run_startup_maintenance(
    obs_opts: &ObservationStoreOptions,
    inst_opts: &InstinctStoreOptions,
) {
    match decay_instinct_confidence(Some(inst_opts)) {
        Ok(0) => {}
        Ok(n) => tracing::debug!("skill-learning: decayed {n} instincts"),
        Err(e) => tracing::warn!("skill-learning: decay failed: {e}"),
    }
    match purge_old_observations(
        crate::observation::DEFAULT_PURGE_MAX_AGE_DAYS,
        Some(obs_opts),
    ) {
        Ok(0) => {}
        Ok(n) => tracing::debug!("skill-learning: purged {n} old observations"),
        Err(e) => tracing::warn!("skill-learning: observation purge failed: {e}"),
    }
    match prune_pending_instincts(
        crate::instinct_store::DEFAULT_PRUNE_PENDING_MAX_AGE_DAYS,
        Some(inst_opts),
    ) {
        Ok(pruned) if pruned.is_empty() => {}
        Ok(pruned) => {
            tracing::debug!("skill-learning: pruned {} pending instincts", pruned.len());
        }
        Err(e) => tracing::warn!("skill-learning: pending prune failed: {e}"),
    }
}

/// 扫描与草稿同 scope 的既有 skills（草稿输出目录同级），构造生命周期决策输入。
/// 跳过 `.archive` / `.tombstones` 目录。
pub fn scan_existing_skills(draft: &LearnedSkillDraft) -> Vec<ExistingSkill> {
    let Some(base) = Path::new(&draft.output_path).parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir_name = entry.file_name().to_string_lossy().to_string();
        if dir_name == ".archive" || dir_name == ".tombstones" {
            continue;
        }
        let skill_file = entry.path().join("SKILL.md");
        let Ok(content) = std::fs::read_to_string(&skill_file) else {
            continue;
        };
        out.push(ExistingSkill::from_content(
            dir_name,
            skill_file.to_string_lossy().to_string(),
            content,
        ));
    }
    out
}

/// 扫描既有 agent 定义（项目级 + 全局双 root；
/// agent 为扁平 `*.md` 布局，此处仅扫顶层，与 `ava-agents` 加载器一致）。
fn scan_existing_agents(cwd: &str) -> Vec<ExistingSkill> {
    let roots = [
        Path::new(cwd).join(".ava").join("agents"),
        data_dir().join("agents"),
    ];
    let mut out = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let name = path
                .file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            out.push(ExistingSkill::from_content(
                name,
                path.to_string_lossy().to_string(),
                content,
            ));
        }
    }
    out
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::instinct::unix_to_iso(secs)
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
