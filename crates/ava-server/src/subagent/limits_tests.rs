//! `limits` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;

#[test]
fn defaults_match_published_constants() {
    assert_eq!(
        SubAgentLimits::default(),
        SubAgentLimits {
            max_concurrent: 8,
            max_spawn_depth: 3
        }
    );
}

#[test]
fn from_env_falls_back_to_defaults_without_override() {
    // 不修改进程环境变量；仅在未设置覆盖时默认值成立。
    if std::env::var("AVA_MAX_CONCURRENT_SUBAGENTS").is_err()
        && std::env::var("AVA_MAX_SPAWN_DEPTH").is_err()
    {
        assert_eq!(SubAgentLimits::from_env(), SubAgentLimits::default());
    }
}

#[test]
fn approval_timeout_unset_means_no_timeout() {
    // 不修改进程环境变量；仅在未设置覆盖时无超时（跟随主会话行为）。
    if std::env::var("AVA_SUBAGENT_APPROVAL_TIMEOUT_SECS").is_err() {
        assert_eq!(approval_timeout_from_env(), None);
    }
}

#[test]
fn team_tools_unset_means_disabled() {
    // 不修改进程环境变量；仅在未设置覆盖时默认关闭。
    if std::env::var("AVA_TEAM_TOOLS").is_err() {
        assert!(!team_tools_enabled_from_env());
    }
}
