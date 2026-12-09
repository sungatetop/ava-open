//! `ava-skill-learning` — 自动学习子系统。
//!
//! 一个闭环学习系统：**观察（Observe）→ 分析（Analyze）→ 进化（Evolve）→
//! 生命周期（Lifecycle）**。通过观察编码会话中的用户消息、工具调用与用户纠正，
//! 提取可复用的「直觉（instinct）」，达到置信度阈值后生成可复用的 SKILL.md。
//!
//! 设计要点：
//! - **纯文件存储**：observation 用 JSONL，instinct 用 JSON，无数据库。
//! - **脱敏优先**：观察数据落盘前做 secret 脱敏与长度截断。
//! - **多后端可插拔**：`ObserverBackend` 注册表（heuristic / llm），LLM 失败降级。
//! - **安全阈值**：多次独立观察（最小簇大小）才生成 skill。
//! - **生命周期安全**：只覆盖 `origin: skill-learning` 生成的 skill。
//!
//! 分层约束：本 crate 依赖 `ava-providers`（LLM 分析）、`ava-tools`（Tool trait）、
//! `ava-skills`（消费生成的 SKILL.md）。**不得依赖业务层（ava-server）**，采集点
//! 由业务层通过端口注入。

pub mod backend;
pub mod config;
pub mod evolution;
pub mod generator;
pub mod heuristic;
pub mod instinct;
pub mod instinct_store;
pub mod lifecycle;
pub mod llm_backend;
pub mod migration;
pub mod observation;
pub mod policy;
pub mod project_context;
pub mod promotion;
pub mod runtime;
pub mod types;

pub use backend::{
    active_backend_name, analyze_with_active_backend, list_observer_backends,
    register_observer_backend, reset_observer_backends_for_test, set_active_observer_backend,
    ObserverBackend, ObserverBackendContext,
};
pub use config::{
    get_skill_learning_config, reset_skill_learning_config, set_skill_learning_config_for_test,
    SkillLearningConfig, SkillLearningLlmConfig, SkillLearningConfigOverrides,
};
pub use evolution::{
    classify_evolution_target, cluster_instincts, generate_agent_candidates,
    generate_all_candidates, generate_skill_candidates, EvolutionCandidate, LearnedArtifactDraft,
};
pub use generator::{
    append_instinct_evidence, generate_agent_draft, generate_skill_draft, get_learned_agent_path,
    write_learned_agent, write_learned_skill, DUPLICATE_SKILL_OVERLAP_THRESHOLD,
};
pub use heuristic::heuristic_analyze;
pub use instinct::{
    build_instinct_id, candidate_from_observation, clamp_confidence, create_instinct,
    is_contradicting_instinct, normalize_instinct, InstinctCandidate, StoredInstinct,
};
pub use instinct_store::{
    decay_instinct_confidence, load_instincts, prune_pending_instincts, save_instinct,
    update_confidence, upsert_candidate, upsert_instinct, InstinctStoreOptions,
    DEFAULT_PRUNE_PENDING_MAX_AGE_DAYS,
};
pub use lifecycle::{
    apply_skill_lifecycle, compare_existing_artifacts, decide_skill_lifecycle,
    is_skill_learning_generated, write_merge_patch, ApplyOutcome, ExistingSkill,
    SkillLifecycleDecision,
};
pub use migration::migrate_legacy_project_ids;
pub use observation::{
    analysis_watermark_path, append_observation, archive_large_observation_file,
    filter_after_watermark, get_observation_file_path, get_skill_learning_root,
    is_inside_skill_learning_storage, load_analysis_watermark, purge_old_observations,
    read_observations, save_analysis_watermark, scrub_observation, scrub_text,
    ObservationStoreOptions, DEFAULT_PURGE_MAX_AGE_DAYS,
};
pub use policy::{
    build_learned_skill_name, decide_default_scope, is_generic_skill_name,
    is_valid_learned_skill_name, normalize_skill_name, should_generate_skill_from_instincts,
};
pub use runtime::{
    run_startup_maintenance, scan_existing_skills, RecordFields, SkillLearningRuntime,
};
pub use promotion::{global_instincts_dir, list_project_ids, promote_cross_project};
pub use project_context::{
    resolve_project_context, ProjectContext, ProjectIdentitySource, ProjectRecord,
};
pub use types::{
    Instinct, InstinctDomain, InstinctStatus, LearnedAgentDraft, LearnedSkillDraft,
    ObservationEvent, ObservationOutcome, SkillLearningScope, SkillObservation,
};
