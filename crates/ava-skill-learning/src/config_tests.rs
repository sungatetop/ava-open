//! `config` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn defaults_apply() {
    reset_skill_learning_config();
    let c = get_skill_learning_config();
    assert_eq!(c.min_confidence, 0.75);
    assert_eq!(c.min_cluster_size, 3);
    assert_eq!(c.llm.failure_threshold, 3);
}

#[test]
fn overrides_apply() {
    set_skill_learning_config_for_test(SkillLearningConfigOverrides {
        min_confidence: Some(0.5),
        min_cluster_size: Some(1),
        llm: None,
    });
    let c = get_skill_learning_config();
    assert_eq!(c.min_confidence, 0.5);
    assert_eq!(c.min_cluster_size, 1);
    assert_eq!(c.llm.failure_threshold, 3);
    reset_skill_learning_config();
}
