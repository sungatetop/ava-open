//! 集中配置。

/// LLM 分析节流配置。
#[derive(Debug, Clone)]
pub struct SkillLearningLlmConfig {
    pub timeout_ms: u64,
    pub max_calls_per_session: u32,
    pub cooldown_ms: u64,
    pub failure_threshold: u32,
    pub circuit_cooldown_ms: u64,
}

/// 学习配置。
#[derive(Debug, Clone)]
pub struct SkillLearningConfig {
    pub min_confidence: f64,
    pub min_cluster_size: usize,
    pub llm: SkillLearningLlmConfig,
}

/// 测试 override。
#[derive(Debug, Clone, Default)]
pub struct SkillLearningConfigOverrides {
    pub min_confidence: Option<f64>,
    pub min_cluster_size: Option<usize>,
    pub llm: Option<SkillLearningLlmConfig>,
}

fn defaults() -> SkillLearningConfig {
    SkillLearningConfig {
        min_confidence: 0.75,
        min_cluster_size: 3,
        llm: SkillLearningLlmConfig {
            timeout_ms: 10_000,
            max_calls_per_session: 20,
            cooldown_ms: 30_000,
            failure_threshold: 3,
            circuit_cooldown_ms: 60_000,
        },
    }
}

use std::sync::Mutex;

// 测试 override（全局，供 set_skill_learning_config_for_test 使用）。
static OVERRIDE: Mutex<Option<SkillLearningConfigOverrides>> = Mutex::new(None);

/// 取当前配置。
pub fn get_skill_learning_config() -> SkillLearningConfig {
    let d = defaults();
    let guard = OVERRIDE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match guard.as_ref() {
        None => d,
        Some(o) => SkillLearningConfig {
            min_confidence: o.min_confidence.unwrap_or(d.min_confidence),
            min_cluster_size: o.min_cluster_size.unwrap_or(d.min_cluster_size),
            llm: o.llm.clone().unwrap_or(d.llm),
        },
    }
}

/// 设置测试 override。
pub fn set_skill_learning_config_for_test(config: SkillLearningConfigOverrides) {
    *OVERRIDE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(config);
}

/// 重置测试 override。
pub fn reset_skill_learning_config() {
    *OVERRIDE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
