#![allow(deprecated)]
//! `goal` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn initial_state_is_active_with_zero_tokens() {
    let g = GoalState::new("build feature".into(), None);
    assert_eq!(g.status, GoalStatus::Active);
    assert_eq!(g.tokens_used, 0);
    assert_eq!(g.turns_executed, 0);
    assert!(g.token_budget.is_none());
}

#[test]
fn pause_resume_roundtrip() {
    let mut g = GoalState::new("goal".into(), None);
    assert!(g.pause());
    assert_eq!(g.status, GoalStatus::Paused);
    // 重复 pause 无效
    assert!(!g.pause());
    assert!(g.resume());
    assert_eq!(g.status, GoalStatus::Active);
    // 未暂停时 resume 无效
    assert!(!g.resume());
}

#[test]
fn resume_from_blocked_reactivates() {
    let mut g = GoalState::new("goal".into(), None);
    g.record_blocked("卡住了");
    g.record_blocked("卡住了");
    g.record_blocked("卡住了");
    assert_eq!(g.status, GoalStatus::Blocked);
    assert!(g.resume());
    assert_eq!(g.status, GoalStatus::Active);
    assert_eq!(g.blocked_attempts, 0);
    assert!(g.last_block_reason.is_none());
    // active 仍不可 resume
    assert!(!g.resume());
}

#[test]
fn mark_turn_error_blocks_active_once() {
    let mut g = GoalState::new("goal".into(), None);
    assert!(g.mark_turn_error("turn_error: model_error"));
    assert_eq!(g.status, GoalStatus::Blocked);
    assert_eq!(g.last_block_reason.as_deref(), Some("turn_error: model_error"));
    // 已 Blocked 不再迁移（幂等）
    assert!(!g.mark_turn_error("turn_error: model_error"));
    // Complete 状态同样不可迁移
    let mut done = GoalState::new("goal".into(), None);
    done.complete();
    assert!(!done.mark_turn_error("turn_error: model_error"));
}

#[test]
fn max_turns_and_continue() {
    let mut g = GoalState::new("goal".into(), None);
    g.turns_executed = MAX_GOAL_TURNS;
    assert!(g.mark_max_turns());
    assert_eq!(g.status, GoalStatus::MaxTurns);
    // 幂等
    assert!(!g.mark_max_turns());
    assert!(g.continue_suspended());
    assert_eq!(g.status, GoalStatus::Active);
    assert_eq!(g.turns_executed, 0);
}

#[test]
fn disarm_only_from_active_and_continue_suspended_rearms() {
    let mut g = GoalState::new("goal".into(), None);
    assert!(g.disarm());
    assert_eq!(g.status, GoalStatus::Disarmed);
    // 幂等：Disarmed 不可再 disarm。
    assert!(!g.disarm());
    // re-arm：重置轮次回到 Active。
    g.increment_turns();
    assert!(g.continue_suspended());
    assert_eq!(g.status, GoalStatus::Active);
    assert_eq!(g.turns_executed, 0);
    // 非 Active 不可 disarm。
    g.pause();
    assert!(!g.disarm());
    assert_eq!(g.status, GoalStatus::Paused);
}

#[test]
fn event_stream_roundtrip_last_write_wins() {
    let tmp = std::env::temp_dir().join(format!("ava_goal_evt_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/goal-ws");
    let store = GoalStore::new(&tmp, ws, Some("s-evt"));
    // 首次迁移：save 落事件流，goal.json 不再写入（验收①）。
    let mut g = GoalState::new("event goal".into(), None);
    g.increment_turns();
    store.save(&g).unwrap();
    assert!(!store.path.exists(), "goal.json 不应再写入");
    assert_eq!(store.load().unwrap().objective, "event goal");
    // last-write-wins：二次迁移投影最新状态。
    g.add_tokens(30);
    store.save(&g).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.objective, "event goal");
    assert_eq!(loaded.tokens_used, 30);
    assert_eq!(loaded.turns_executed, 1);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn event_stream_seeds_legacy_json_once() {
    let tmp = std::env::temp_dir().join(format!("ava_goal_seed_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/goal-ws");
    let store = GoalStore::new(&tmp, ws, Some("s-seed"));
    // 预置旧 goal.json（历史遗留），事件流为空 → load 时 seed 一次。
    let legacy = GoalState::new("legacy goal".into(), Some(99));
    store.save_file(&legacy).unwrap();
    assert_eq!(store.load().unwrap().objective, "legacy goal");
    // 流非空后不再读文件：改写 goal.json 不影响投影。
    let tampered = GoalState::new("tampered".into(), None);
    store.save_file(&tampered).unwrap();
    assert_eq!(store.load().unwrap().objective, "legacy goal");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn event_stream_clear_writes_tombstone() {
    let tmp = std::env::temp_dir().join(format!("ava_goal_tomb_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/goal-ws");
    let store = GoalStore::new(&tmp, ws, Some("s-tomb"));
    store
        .save(&GoalState::new("to be cleared".into(), None))
        .unwrap();
    store.clear().unwrap();
    // tombstone 投影为 None；旧 goal.json 一并删除（防 seed 复活）。
    assert!(store.load().is_none());
    assert!(!store.path.exists());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn last_notice_payload_scans_last_match() {
    let tmp = std::env::temp_dir().join(format!("ava_goal_scan_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let path = tmp.join("scan.jsonl");
    let mut session = crate::Session::start(&tmp, std::path::Path::new("/tmp/goal-ws")).unwrap();
    session.append_notice("u1", "goal_change", r#""first""#).unwrap();
    session.append_user("u2", "hello").unwrap();
    session.append_notice("u3", "other_kind", "skip me").unwrap();
    session.append_notice("u4", "goal_change", r#""second""#).unwrap();
    let _ = std::fs::copy(&session.path, &path);
    // last-write-wins：反扫取最后一条匹配（跨其它 item/subtype）。
    assert_eq!(
        crate::transcript::last_notice_payload(&path, "goal_change").as_deref(),
        Some(r#""second""#)
    );
    // 独立血缘锚点（parent_uuid None）也参与投影（goal 事件写入形态）。
    super::append_goal_event(&path, r#""third""#).unwrap();
    assert_eq!(
        crate::transcript::last_notice_payload(&path, "goal_change").as_deref(),
        Some(r#""third""#)
    );
    // 文件缺失：None（空流判据）。
    assert!(crate::transcript::last_notice_payload(&tmp.join("missing.jsonl"), "goal_change").is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn budget_limit_after_tokens() {
    let mut g = GoalState::new("goal".into(), Some(100));
    g.add_tokens(60);
    assert_eq!(g.status, GoalStatus::Active);
    g.add_tokens(40);
    assert_eq!(g.status, GoalStatus::BudgetLimited);
    // 非 active 时 add_tokens 无效
    assert!(!g.add_tokens(10));
}

#[test]
fn blocked_after_three_same_reasons() {
    let mut g = GoalState::new("goal".into(), None);
    g.record_blocked("cannot connect");
    assert_eq!(g.status, GoalStatus::Active);
    g.record_blocked("cannot connect");
    assert_eq!(g.status, GoalStatus::Active);
    g.record_blocked("cannot connect");
    assert_eq!(g.status, GoalStatus::Blocked);
    // 不同原因会重置计数
    let mut g2 = GoalState::new("goal".into(), None);
    g2.record_blocked("a");
    g2.record_blocked("b");
    g2.record_blocked("a");
    assert_eq!(g2.status, GoalStatus::Active);
}

#[test]
fn complete_marks_done() {
    let mut g = GoalState::new("goal".into(), None);
    assert!(g.complete());
    assert_eq!(g.status, GoalStatus::Complete);
}

#[test]
fn edit_preserves_state_and_accounting() {
    let mut g = GoalState::new("old objective".into(), Some(500));
    g.add_tokens(120);
    g.increment_turns();
    assert!(g.edit("new objective".into(), Some(1000)));
    assert_eq!(g.objective, "new objective");
    assert_eq!(g.token_budget, Some(1000));
    // 状态/计账/轮次全部保留
    assert_eq!(g.status, GoalStatus::Active);
    assert_eq!(g.tokens_used, 120);
    assert_eq!(g.turns_executed, 1);
    // 已完成目标不可编辑
    g.complete();
    assert!(!g.edit("should fail".into(), None));
    assert_eq!(g.objective, "new objective");
}

#[test]
fn edit_higher_budget_revives_budget_limited_goal() {
    let mut g = GoalState::new("goal".into(), Some(100));
    g.add_tokens(100);
    assert_eq!(g.status, GoalStatus::BudgetLimited);
    // 提额未超过已用量：仍受限
    assert!(g.edit("goal".into(), Some(100)));
    assert_eq!(g.status, GoalStatus::BudgetLimited);
    // 提额超过已用量 → 复活回 Active
    assert!(g.edit("goal".into(), Some(300)));
    assert_eq!(g.status, GoalStatus::Active);
    // 复活后可继续记账，再次耗尽仍会受限
    assert!(g.add_tokens(50));
    assert_eq!(g.status, GoalStatus::Active);
    g.add_tokens(200);
    assert_eq!(g.status, GoalStatus::BudgetLimited);
    // Complete 不可编辑复活
    g.complete();
    assert!(!g.edit("x".into(), Some(10_000)));
    assert_eq!(g.status, GoalStatus::Complete);
}

#[test]
fn store_roundtrip() {
    let tmp = std::env::temp_dir().join(format!("ava_goal_rt_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/goal-ws");
    let store = GoalStore::new(&tmp, ws, None);
    let mut g = GoalState::new("persist me".into(), Some(500));
    g.increment_turns();
    store.save(&g).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.objective, "persist me");
    assert_eq!(loaded.token_budget, Some(500));
    assert_eq!(loaded.turns_executed, 1);
    store.clear().unwrap();
    assert!(store.load().is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn store_is_session_isolated() {
    let tmp = std::env::temp_dir().join(format!("ava_goal_sess_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/goal-ws");
    // 同一工作空间、两个不同会话，目标互不覆盖。
    let store_a = GoalStore::new(&tmp, ws, Some("session-a"));
    let store_b = GoalStore::new(&tmp, ws, Some("session-b"));
    store_a
        .save(&GoalState::new("goal of A".into(), None))
        .unwrap();
    store_b
        .save(&GoalState::new("goal of B".into(), None))
        .unwrap();
    assert_eq!(store_a.load().unwrap().objective, "goal of A");
    assert_eq!(store_b.load().unwrap().objective, "goal of B");
    // 工作区级（无 session）与任一会话隔离。
    let store_ws = GoalStore::new(&tmp, ws, None);
    assert!(store_ws.load().is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}
