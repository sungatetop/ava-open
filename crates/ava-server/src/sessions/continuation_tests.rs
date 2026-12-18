//! `continuation` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 idle 拉起判定（[`GoalPullDecision`] 守卫链：开关 / 中断让行 / 错误
//! 熔断 / 无 goal / 非 active / 轮次耗尽 / 预留）与 run 输入构造、提示词、
//! 错误状态集。轮次由带 `TranscriptSource::Goal` 的 user 消息派生（落盘即
//! 准入），人类轮次天然不计数。

use super::{goal_error_turn, goal_round_prompt, goal_round_run_input, GoalFollowUp, GoalPullDecision};
use ava_harness::transcript::goal_service::{self, GoalCommandOutcome};
use crate::session_run::{RunSource, SessionEvent, SessionEventEmitter};
use ava_harness::transcript::goal::{GoalBlockCode, GoalPhase, GoalStore};
use ava_harness::transcript::{
    TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole, TranscriptSource,
    UserPartition,
};
use serial_test::serial;
use std::sync::Arc;

fn noop_emitter() -> SessionEventEmitter {
    Arc::new(|_: &SessionEvent| {})
}

/// 会话绑定临时 store（transcript 随 goal.json 同目录隔离）。
fn temp_store(tag: &str) -> (std::path::PathBuf, GoalStore) {
    let dir = std::env::temp_dir().join(format!("ava_cont2_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let store = GoalStore::new_in(&UserPartition::public(&dir), &dir, Some("s-cont"));
    (dir, store)
}

/// 落一条带 goal 来源的 user 轮次行（模拟续跑主输入落盘 → fold 派生 +1）。
fn append_goal_round_line(store: &GoalStore, goal_id: &str, round: u32) {
    let path = store
        .transcript_path()
        .expect("session-bound store has transcript path")
        .to_path_buf();
    let _ = std::fs::create_dir_all(path.parent().expect("parent dir"));
    let item = TranscriptItem {
        item_type: "user".into(),
        uuid: Some(ava_harness::transcript::next_uuid()),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::User,
            content: vec![TranscriptBlock::Text {
                text: "continue".into(),
            }],
            source: Some(TranscriptSource::Goal {
                goal_id: goal_id.to_string(),
                round,
            }),
        }),
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(file, "{}", serde_json::to_string(&item).unwrap()).unwrap();
}

/// seed 一个 active goal 并返回快照。
fn seed_goal(store: &GoalStore, objective: &str, max_goal_rounds: u32) -> ava_harness::transcript::goal::GoalSnapshot {
    match goal_service::create_goal(store, objective, max_goal_rounds, None) {
        Ok(GoalCommandOutcome::Updated(goal)) => goal,
        other => panic!("seed_goal failed: {other:?}"),
    }
}

/// 断言决策为 Yield。
fn assert_yield(decision: &GoalPullDecision) {
    assert!(matches!(decision, GoalPullDecision::Yield), "expect Yield, got {decision:?}");
}

/// 断言决策为 Continue 并解构（goal_id, round, prompt）。
fn assert_continue(decision: &GoalPullDecision) -> (String, u32, String) {
    match decision {
        GoalPullDecision::Continue {
            goal_id,
            round,
            prompt,
        } => (goal_id.clone(), *round, prompt.clone()),
        other => panic!("expect Continue, got {other:?}"),
    }
}

#[test]
#[serial]
fn decide_pull_yields_when_disabled() {
    let (dir, store) = temp_store("disabled");
    seed_goal(&store, "立项", 4);
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), false);
    // 开关关闭（T7b）：有 active goal 也不拉起、不迁移。
    assert_yield(&follow_up.decide_pull(None));
    let goal = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.phase, GoalPhase::Active);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_yields_without_goal() {
    let (dir, store) = temp_store("no_goal");
    let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
    assert_yield(&follow_up.decide_pull(None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_yields_when_interrupted() {
    // 用户中断让行（keepInbox 语义）：不自动续跑、也不迁移状态。
    let (dir, store) = temp_store("interrupted");
    seed_goal(&store, "立项", 4);
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    assert_yield(&follow_up.decide_pull(Some("interrupted")));
    let goal = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.phase, GoalPhase::Active);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_blocks_on_turn_error_once() {
    // 错误回合熔断：首次命中即持久迁移 Blocked(code=turn-error)；此后再次
    // 错误（phase 已 Blocked）为 no-op，revision 不变（幂等）。
    let (dir, store) = temp_store("turn_error");
    seed_goal(&store, "立项", 4);
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    assert_yield(&follow_up.decide_pull(Some("model_error")));
    let blocked = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    assert_eq!(
        blocked.blocked_reason.as_ref().map(|b| b.code.as_str()),
        Some(GoalBlockCode::turn_error().as_str())
    );
    assert_eq!(
        blocked.blocked_reason.as_ref().map(|b| b.message.as_str()),
        Some("turn_error: model_error")
    );
    // 幂等：第二次错误不重复迁移。
    assert_yield(&follow_up.decide_pull(Some("max_turns_exceeded")));
    let again = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(again.revision, blocked.revision);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_yields_when_not_active() {
    // 非 active（Paused / Blocked / Complete）一律让行。
    let (dir, store) = temp_store("paused");
    seed_goal(&store, "立项", 4);
    goal_service::pause_goal(&store, None).unwrap();
    let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
    assert_yield(&follow_up.decide_pull(None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_reserves_next_round() {
    // 正常拉起：Continue{round: 1}（rounds 由 goal source 消息派生，人类
    // 轮次不计数——即便 transcript 已有人类消息也保持 0 + 预留 1）。
    let (dir, store) = temp_store("reserve");
    let goal = seed_goal(&store, "推进重构", 4);
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    let (goal_id, round, prompt) = assert_continue(&follow_up.decide_pull(None));
    assert_eq!(goal_id, goal.id.as_str());
    assert_eq!(round, 1, "首轮预留 = rounds_started(0) + 1");
    assert!(prompt.contains("<goal_round>"), "续跑提示为 <goal_round> 块");
    // 预留不落盘：goal 保持 Active、rounds 仍 0（run 开跑落盘才准入）。
    let snapshot = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(snapshot.phase, GoalPhase::Active);
    assert_eq!(store.fold().unwrap().rounds_started(), 0);
    // run 输入构造：RunSource::Goal + goal_round 随行 + 主输入即提示词。
    let decision = follow_up.decide_pull(None);
    let input = goal_round_run_input(&decision).expect("Continue → RunInput");
    assert!(matches!(input.source, RunSource::Goal));
    let gr = input.goal_round.expect("goal_round attached");
    assert_eq!(gr.goal_id, goal.id.as_str());
    assert_eq!(gr.round, 1);
    assert!(matches!(
        input.content.first(),
        Some(ava_providers::InputContentBlock::Text { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_blocks_at_round_cap() {
    // 轮次耗尽：rounds >= max → 持久 block(round-limit)；此后判定（已
    // Blocked）继续让行，不重复迁移。
    let (dir, store) = temp_store("cap");
    let goal = seed_goal(&store, "立项", 2);
    append_goal_round_line(&store, goal.id.as_str(), 1);
    append_goal_round_line(&store, goal.id.as_str(), 2);
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    assert_yield(&follow_up.decide_pull(None));
    let blocked = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    assert_eq!(
        blocked.blocked_reason.as_ref().map(|b| b.code.as_str()),
        Some(GoalBlockCode::round_limit().as_str())
    );
    assert_eq!(store.fold().unwrap().rounds_started(), 2, "轮次派生不跳号");
    // 已 Blocked 后继续让行。
    assert_yield(&follow_up.decide_pull(None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn decide_pull_after_run_reads_sink_status() {
    // decide_pull_after_run 读 sink 写入的本 run 终态：success → 拉起；
    // 错误 → 熔断让行；run 起始 reset 后不残留。
    let (dir, store) = temp_store("after_run");
    seed_goal(&store, "立项", 4);
    let follow_up = GoalFollowUp::new(store.clone(), noop_emitter(), true);
    follow_up.observe_turn_status("success");
    assert_continue(&follow_up.decide_pull_after_run());
    follow_up.observe_turn_status("model_error");
    assert_yield(&follow_up.decide_pull_after_run());
    let blocked = goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn reset_turn_status_clears_last_run_status() {
    // 上一 run 的 interrupted 不得跨 run 残留：run 起始重置后恢复拉起
    // （否则用户中断过一次，后续新建目标永不续跑）。
    let (dir, store) = temp_store("reset");
    seed_goal(&store, "立项", 4);
    let follow_up = GoalFollowUp::new(store, noop_emitter(), true);
    follow_up.observe_turn_status("interrupted");
    assert_yield(&follow_up.decide_pull_after_run());
    follow_up.reset_turn_status();
    assert_continue(&follow_up.decide_pull_after_run());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn goal_round_prompt_carries_audit_sections() {
    let prompt = goal_round_prompt("推进重构", 3, 8);
    assert!(prompt.contains("<goal_round>"));
    assert!(prompt.contains("Objective: \"推进重构\""), "目标以 JSON 字面量引用");
    assert!(prompt.contains("Round: 3/8"));
    assert!(prompt.contains("Completion Audit"));
    assert!(prompt.contains("Blocked Audit"));
    assert!(prompt.contains("UpdateGoal(complete)"));
}

#[test]
fn goal_error_turn_status_set() {
    // 错误集命中；success / interrupted（用户中断单独让行）/ 未知状态不命中。
    assert!(goal_error_turn("model_error"));
    assert!(goal_error_turn("prompt_too_long"));
    assert!(goal_error_turn("reactive_compact_failed"));
    assert!(goal_error_turn("hook_blocked"));
    assert!(goal_error_turn("max_turns_exceeded"));
    assert!(goal_error_turn("budget_exceeded"));
    assert!(!goal_error_turn("success"));
    assert!(!goal_error_turn("interrupted"));
    assert!(!goal_error_turn("stopped"));
}
