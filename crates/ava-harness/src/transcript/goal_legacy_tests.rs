//! `goal_legacy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn project_payload_reads_v1_state() {
    let payload = r#"{"objective":"build feature","status":"paused","last_block_reason":"stuck"}"#;
    let state = project_goal_payload(payload).unwrap();
    assert_eq!(state.objective, "build feature");
    assert_eq!(state.status, GoalStatus::Paused);
    assert_eq!(state.last_block_reason.as_deref(), Some("stuck"));
}

#[test]
fn project_payload_tombstone_and_junk() {
    assert!(project_goal_payload("null").is_none());
    assert!(project_goal_payload("not-json").is_none());
}

#[test]
fn unknown_v1_accounting_fields_are_ignored() {
    // 旧计账字段（tokens / 轮次 / 耗时 / 阻塞计数）在 v:2 无对应物，解析时忽略。
    let payload = r#"{"objective":"legacy","status":"active","tokens_used":120,"turns_executed":3,"accumulated_active_ms":9,"blocked_attempts":1}"#;
    let state = project_goal_payload(payload).unwrap();
    assert_eq!(state.objective, "legacy");
    assert_eq!(state.status, GoalStatus::Active);
    assert!(state.last_block_reason.is_none());
}

#[test]
fn v1_max_turns_is_the_seed_round_cap() {
    assert_eq!(MAX_GOAL_TURNS, 150);
}
