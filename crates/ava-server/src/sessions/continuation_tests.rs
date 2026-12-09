#![allow(deprecated)]
//! `continuation` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 H4 拆分后的双通道判定：wrapup（预算收尾，同 turn 注入不唤醒）、
//! follow-up（active 续跑引导）、resume 收拢判定与 run 启动 active 快照。

use super::{resume_continuation_prompt, GoalFollowUp};
use crate::session_run::{SessionEvent, SessionEventEmitter};
use ava_harness::transcript::goal::{GoalState, GoalStatus, GoalStore};
use serial_test::serial;
use std::path::Path;
use std::sync::Arc;

fn noop_emitter() -> SessionEventEmitter {
    Arc::new(|_: &SessionEvent| {})
}

fn temp_store(tag: &str) -> (std::path::PathBuf, GoalStore) {
    let dir = std::env::temp_dir().join(format!("ava_cont_{}_{}", tag, std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let store = GoalStore::new(&dir, Path::new("/tmp/cont-ws"), None);
    (dir, store)
}

fn budget_limited_store(tag: &str) -> (std::path::PathBuf, GoalStore) {
    let (dir, store) = temp_store(tag);
    store.save(&GoalState::new("g".into(), Some(100))).unwrap();
    let mut goal = store.load().unwrap();
    assert!(goal.add_tokens(100));
    store.save(&goal).unwrap();
    assert_eq!(store.load().unwrap().status, GoalStatus::BudgetLimited);
    (dir, store)
}

#[test]
#[serial]
fn poll_wrapup_injects_budget_limit_once() {
    let (dir, store) = budget_limited_store("wrap_once");
    let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
    // 首次收口：注入收尾引导（meta 消息）。
    let batch = follow_up.poll_wrapup();
    assert_eq!(batch.len(), 1);
    let text = match &batch[0] {
        ava_harness::message::AgentMessage::User(u) => u
            .content
            .iter()
            .filter_map(|b| match b {
                ava_providers::InputContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => panic!("expected user meta message"),
    };
    assert!(text.contains("budget_limit"));
    // once 置位：再收口返回空（同 turn 散场，不重复注入）。
    assert!(follow_up.poll_wrapup().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn poll_wrapup_skips_on_error_or_interrupted_status() {
    for status in ["model_error", "interrupted", "max_turns_exceeded"] {
        let (dir, store) = budget_limited_store("wrap_guard");
        let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
        follow_up.observe_turn_status(status);
        assert!(follow_up.poll_wrapup().is_empty(), "{status} 回合不应收尾");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
#[serial]
fn poll_no_longer_injects_budget_wrapup() {
    // 拆分后 follow-up 只负责 active 续跑：BudgetLimited 走 active 守卫返回空
    // （收尾改经 wrapup 通道，不再经 follow-up 开新轮）。
    let (dir, store) = budget_limited_store("poll_budget");
    let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
    assert!(follow_up.poll().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn is_active_reflects_goal_status() {
    let (dir, store) = temp_store("active");
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    // 无 goal：不判定 active。
    assert!(!follow_up.is_active());
    store.save(&GoalState::new("g".into(), None)).unwrap();
    assert!(follow_up.is_active());
    let mut goal = store.load().unwrap();
    goal.pause();
    store.save(&goal).unwrap();
    assert!(!follow_up.is_active());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn resume_continuation_prompt_guard_chain() {
    // 无 goal → 不续跑。
    let (dir, store) = temp_store("resume_none");
    assert!(resume_continuation_prompt(&store, true).is_none());
    let _ = std::fs::remove_dir_all(&dir);

    // 非 active（completed）→ 不续跑。
    let (dir, store) = temp_store("resume_done");
    let mut goal = GoalState::new("g".into(), None);
    goal.complete();
    store.save(&goal).unwrap();
    assert!(resume_continuation_prompt(&store, true).is_none());
    let _ = std::fs::remove_dir_all(&dir);

    // active → prompt（轮次累积由 TurnStats 投影在 run 收尾同步，此处只读）。
    let (dir, store) = temp_store("resume_active");
    store.save(&GoalState::new("g".into(), None)).unwrap();
    let prompt = resume_continuation_prompt(&store, true);
    assert!(prompt.is_some());
    assert_eq!(store.load().unwrap().turns_executed, 0, "resume 判定不计数");
    let _ = std::fs::remove_dir_all(&dir);

    // 达轮次上限 → 迁移 MaxTurns，不续跑。
    let (dir, store) = temp_store("resume_cap");
    let mut goal = GoalState::new("g".into(), None);
    goal.turns_executed = ava_harness::transcript::goal::MAX_GOAL_TURNS;
    store.save(&goal).unwrap();
    assert!(resume_continuation_prompt(&store, true).is_none());
    assert_eq!(store.load().unwrap().status, GoalStatus::MaxTurns);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn disarmed_goal_blocks_continuation_and_accounting() {
    // 会话恢复 disarmed（阶段 D）：守卫链全口径按非 Active 跳过——续跑判定
    // 不注入、token 计账不累加，根除无人值守空烧。
    let (dir, store) = temp_store("disarmed");
    let mut goal = GoalState::new("g".into(), None);
    goal.increment_turns();
    assert!(goal.disarm());
    store.save(&goal).unwrap();
    assert_eq!(store.load().unwrap().status, GoalStatus::Disarmed);

    assert!(resume_continuation_prompt(&store, true).is_none());
    assert_eq!(store.load().unwrap().turns_executed, 1, "不注入不计数");

    // disarmed：资源累积（TurnStats 投影差值入口）按非 Active 跳过。
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    follow_up.observe_turn_stats(2, 520);
    assert_eq!(store.load().unwrap().tokens_used, 0, "disarmed 不计账");
    assert_eq!(store.load().unwrap().turns_executed, 1, "disarmed 不计数");
    assert_eq!(store.load().unwrap().status, GoalStatus::Disarmed);

    // is_active（run 启动快照）同口径跳过。
    assert!(!follow_up.is_active());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn disarmed_goal_rearms_via_continue_suspended() {
    // 用户显式 continue：Disarmed → Active（re-arm）→ 守卫链恢复续跑与计账。
    let (dir, store) = temp_store("rearm");
    let mut goal = GoalState::new("g".into(), None);
    goal.increment_turns();
    goal.disarm();
    store.save(&goal).unwrap();
    assert!(resume_continuation_prompt(&store, true).is_none());

    // /goal continue → re-arm（事件流落 Active 迁移）。
    let mut reloaded = store.load().unwrap();
    assert!(reloaded.continue_suspended());
    store.save(&reloaded).unwrap();
    assert_eq!(store.load().unwrap().status, GoalStatus::Active);
    assert!(resume_continuation_prompt(&store, true).is_some());
    // re-arm 后恢复计账（TurnStats 投影差值入口）。
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    follow_up.observe_turn_stats(1, 10);
    let goal = store.load().unwrap();
    assert_eq!(goal.tokens_used, 10, "re-arm 后恢复计账");
    assert_eq!(goal.turns_executed, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn disabled_continuation_leaves_active_goal_to_letters_and_heartbeat() {
    // T7b：butler 常驻会话关闭自动续跑——goal Active 也不注入、不计数、不迁移。
    let (dir, store) = temp_store("t7b_poll");
    store.save(&GoalState::new("立项".into(), None)).unwrap();
    let disabled = GoalFollowUp::new(store.clone(), noop_emitter(), false);
    // 即便回合成功结束，也不开新轮。
    disabled.observe_turn_status("success");
    assert!(disabled.poll().is_empty(), "关闭续跑后 poll 必须返回空");
    let goal = store.load().unwrap();
    assert_eq!(goal.status, GoalStatus::Active, "不得迁移状态");
    assert_eq!(goal.turns_executed, 0, "不得计数");

    // 开关作用域是会话装配而非 goal：同一 store 打开开关即恢复注入语义
    // （轮次累积由 TurnStats 投影在 run 收尾同步，poll 不再计数）。
    let enabled = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    enabled.observe_turn_status("success");
    assert_eq!(enabled.poll().len(), 1);
    assert_eq!(
        store.load().unwrap().turns_executed,
        0,
        "poll 不计数（累积走投影同步）"
    );

    // resume 空闲拉起入口同口径：关闭时不续跑（轮次由投影同步，与此开关无关）。
    assert!(resume_continuation_prompt(&store, false).is_none());
    assert_eq!(store.load().unwrap().turns_executed, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn observe_turn_stats_accumulates_and_migrates_budget() {
    // active goal：轮次逐个计数、token 累加；越限迁移 BudgetLimited。
    let (dir, store) = temp_store("ots_accum");
    store.save(&GoalState::new("g".into(), Some(200))).unwrap();
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    follow_up.observe_turn_stats(2, 150);
    let goal = store.load().unwrap();
    assert_eq!(goal.turns_executed, 2);
    assert_eq!(goal.tokens_used, 150);
    assert_eq!(goal.status, GoalStatus::Active);
    // 第二次差值：继续累加；token 越限迁移 budget_limited。
    follow_up.observe_turn_stats(1, 100);
    let goal = store.load().unwrap();
    assert_eq!(goal.turns_executed, 3);
    assert_eq!(goal.tokens_used, 250);
    assert_eq!(goal.status, GoalStatus::BudgetLimited);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn observe_turn_stats_zero_delta_skips_state_change() {
    // 零差值（run 无 result item / 投影未变）不产生状态变更。
    let (dir, store) = temp_store("ots_zero");
    store.save(&GoalState::new("g".into(), None)).unwrap();
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    follow_up.observe_turn_stats(0, 0);
    let goal = store.load().unwrap();
    assert_eq!(goal.turns_executed, 0);
    assert_eq!(goal.tokens_used, 0);
    assert_eq!(goal.status, GoalStatus::Active);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn session_bound_goal_rebuilds_from_event_stream_without_goal_json() {
    // 验收（投影契约 Phase 2）：会话绑定 goal 的累积量活在 goal_change 事件流
    // （goal.json 仅 seed 源，不再写入）——无 goal.json 时新 store 实例（模拟
    // 重启）经 transcript 重放重建轮次与 token。
    let dir = std::env::temp_dir().join(format!("ava_cont_rebuild_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let store = GoalStore::new(&dir, &dir, Some("s-rebuild"));
    store.save(&GoalState::new("重建".into(), None)).unwrap();
    let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
    follow_up.observe_turn_stats(3, 450);
    // 新实例重放事件流（流非空直接投影，不走 goal.json seed）。
    let reloaded = GoalStore::new(&dir, &dir, Some("s-rebuild"))
        .load()
        .unwrap();
    assert_eq!(reloaded.turns_executed, 3);
    assert_eq!(reloaded.tokens_used, 450);
    assert_eq!(reloaded.status, GoalStatus::Active);
    let _ = std::fs::remove_dir_all(&dir);
}
