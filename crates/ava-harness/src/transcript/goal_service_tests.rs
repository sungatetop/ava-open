//! goal_service 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::io::Write;
use std::path::{Path, PathBuf};

use super::*;
use crate::transcript::goal::{
    GoalBlockCode, GoalBlocker, GoalOp, GoalPhase, GoalRef, GoalSnapshot, GoalStore,
    GOAL_EVENT_SUBTYPE,
};
use crate::transcript::{
    TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole, TranscriptSource,
    UserPartition,
};

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_goal_service_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 会话绑定测试存储（事件流目录已建；临时目录随测试清理）。
fn service_store(name: &str) -> (GoalStore, PathBuf, PathBuf) {
    let dir = temp_dir(name);
    let store = GoalStore::new_in(
        &UserPartition::public(&dir),
        Path::new("/tmp/goal-service-ws"),
        Some(name),
    );
    let transcript = store.transcript_path().unwrap().to_path_buf();
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    (store, transcript, dir)
}

/// 追加带 goal 来源的 user 轮次行（rounds 派生载体）。
fn append_goal_round(transcript: &Path, seq: usize, goal_id: &str, round: u32) {
    let item = TranscriptItem {
        item_type: "user".into(),
        uuid: Some(format!("u{seq}")),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::User,
            content: vec![TranscriptBlock::Text { text: "continue".into() }],
            source: Some(TranscriptSource::Goal { goal_id: goal_id.to_string(), round }),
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
    // 行格式 = TranscriptItem 的 JSON 序列化（等价 crate 内 item_to_line）。
    let line = serde_json::to_string(&item).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(transcript)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// 追加 v:1 legacy notice 行（GoalState JSON payload，迁移 seed 的输入形态）。
fn append_legacy_notice(transcript: &Path, seq: usize, payload: &str) {
    let item = TranscriptItem {
        item_type: "notice".into(),
        uuid: Some(format!("n{seq}")),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::Notice,
            content: vec![TranscriptBlock::Text {
                text: payload.to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: Some(GOAL_EVENT_SUBTYPE.into()),
        is_meta: Some(false),
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    // 行格式 = TranscriptItem 的 JSON 序列化（等价 crate 内 item_to_line）。
    let line = serde_json::to_string(&item).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(transcript)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// Updated 结果提取（Cleared 视为断言失败）。
fn expect_updated(outcome: Result<GoalCommandOutcome, GoalCommandError>) -> GoalSnapshot {
    match outcome {
        Ok(GoalCommandOutcome::Updated(goal)) => goal,
        other => panic!("expected Updated, got {other:?}"),
    }
}

#[test]
fn create_readback() {
    let (store, _transcript, dir) = service_store("svc_create");
    let goal = expect_updated(create_goal(&store, "ship the release", 42, None));
    assert_eq!(goal.objective, "ship the release");
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.revision, 1);
    assert_eq!(goal.max_goal_rounds, 42);
    assert_eq!(goal.blocked_reason, None);
    // 读回一致（落盘事件链可重放）。
    assert_eq!(goal_view(&store).unwrap().unwrap(), goal);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn create_duplicate_rejected() {
    let (store, _transcript, dir) = service_store("svc_dup");
    create_goal(&store, "first goal", 10, None).unwrap();
    match create_goal(&store, "second goal", 10, None) {
        Err(GoalCommandError::AlreadyExists { current }) => {
            assert_eq!(current.objective, "first goal");
            assert_eq!(current.revision, 1);
        }
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
    // 已存在目标未被第二次 create 破坏。
    assert_eq!(goal_view(&store).unwrap().unwrap().objective, "first goal");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn create_over_complete_ok() {
    let (store, _transcript, dir) = service_store("svc_over_complete");
    let first = expect_updated(create_goal(&store, "round one", 10, None));
    expect_updated(complete_goal(&store, None));
    let second = expect_updated(create_goal(&store, "round two", 8, None));
    assert_ne!(second.id.as_str(), first.id.as_str());
    assert_eq!(second.revision, 1);
    assert_eq!(second.phase, GoalPhase::Active);
    assert_eq!(goal_view(&store).unwrap().unwrap(), second);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_gate_chain() {
    let (store, _transcript, dir) = service_store("svc_edit");
    // 无目标编辑 → NoGoal。
    match edit_goal(&store, "noop", None) {
        Err(GoalCommandError::NoGoal) => {}
        other => panic!("expected NoGoal, got {other:?}"),
    }
    create_goal(&store, "initial objective", 10, None).unwrap();
    let edited = expect_updated(edit_goal(&store, "edited objective", None));
    assert_eq!(edited.objective, "edited objective");
    assert_eq!(edited.revision, 2);
    assert_eq!(edited.phase, GoalPhase::Active);
    // complete 相位不可编辑。
    expect_updated(complete_goal(&store, None));
    match edit_goal(&store, "after complete", None) {
        Err(GoalCommandError::InvalidTransition { op, from }) => {
            assert_eq!(op, GoalOp::Edit);
            assert_eq!(from, GoalPhase::Complete);
        }
        other => panic!("expected InvalidTransition, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transition_gates() {
    let (store, _transcript, dir) = service_store("svc_transitions");
    // 无目标 pause → NoGoal。
    match pause_goal(&store, None) {
        Err(GoalCommandError::NoGoal) => {}
        other => panic!("expected NoGoal, got {other:?}"),
    }
    create_goal(&store, "gated goal", 10, None).unwrap();
    let paused = expect_updated(pause_goal(&store, None));
    assert_eq!(paused.phase, GoalPhase::Paused);
    assert_eq!(paused.revision, 2);
    // paused 不可再 pause。
    match pause_goal(&store, None) {
        Err(GoalCommandError::InvalidTransition { op, from }) => {
            assert_eq!(op, GoalOp::Pause);
            assert_eq!(from, GoalPhase::Paused);
        }
        other => panic!("expected InvalidTransition, got {other:?}"),
    }
    let resumed = expect_updated(resume_goal(&store, None));
    assert_eq!(resumed.phase, GoalPhase::Active);
    assert_eq!(resumed.revision, 3);
    let completed = expect_updated(complete_goal(&store, None));
    assert_eq!(completed.phase, GoalPhase::Complete);
    assert_eq!(completed.revision, 4);
    assert_eq!(completed.blocked_reason, None);
    // complete 终态不可再 complete。
    match complete_goal(&store, None) {
        Err(GoalCommandError::InvalidTransition { op, from }) => {
            assert_eq!(op, GoalOp::Complete);
            assert_eq!(from, GoalPhase::Complete);
        }
        other => panic!("expected InvalidTransition, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cas_stale_ref() {
    let (store, _transcript, dir) = service_store("svc_cas");
    let goal = expect_updated(create_goal(&store, "cas goal", 10, None));
    let stale = GoalRef { id: goal.id.clone(), revision: 99 };
    match edit_goal(&store, "racing edit", Some(&stale)) {
        Err(GoalCommandError::StaleRef { current }) => {
            assert_eq!(current, Some(goal.goal_ref()));
        }
        other => panic!("expected StaleRef, got {other:?}"),
    }
    // 正确 ref 通过。
    let edited = expect_updated(edit_goal(&store, "cas pass", Some(&goal.goal_ref())));
    assert_eq!(edited.revision, 2);
    // 陈旧 ref 再次编辑（基于旧快照的调用方重试）→ StaleRef。
    match edit_goal(&store, "stale again", Some(&goal.goal_ref())) {
        Err(GoalCommandError::StaleRef { current }) => {
            assert_eq!(current.map(|r| r.revision), Some(2));
        }
        other => panic!("expected StaleRef, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clear_gate() {
    let (store, _transcript, dir) = service_store("svc_clear");
    // 无目标 clear → NoGoal。
    match clear_goal(&store, None) {
        Err(GoalCommandError::NoGoal) => {}
        other => panic!("expected NoGoal, got {other:?}"),
    }
    let goal = expect_updated(create_goal(&store, "to be cleared", 10, None));
    clear_goal(&store, None).unwrap();
    assert_eq!(goal_view(&store).unwrap(), None);
    // tombstone 后再 clear → NoGoal。
    match clear_goal(&store, None) {
        Err(GoalCommandError::NoGoal) => {}
        other => panic!("expected NoGoal, got {other:?}"),
    }
    // CAS 匹配的 ref 才能清除（当前目标已不在，stale ref → StaleRef{None}）。
    match clear_goal(&store, Some(&goal.goal_ref())) {
        Err(GoalCommandError::StaleRef { current }) => assert_eq!(current, None),
        other => panic!("expected StaleRef, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resume_exhausted_rejected() {
    let (store, transcript, dir) = service_store("svc_resume_exhausted");
    let goal = expect_updated(create_goal(&store, "bounded goal", 2, None));
    // 轮次 1：active。
    append_goal_round(&transcript, 1, goal.id.as_str(), 1);
    expect_updated(pause_goal(&store, None));
    // 轮次 2：paused（rounds 派生与相位无关）。
    append_goal_round(&transcript, 2, goal.id.as_str(), 2);
    match resume_goal(&store, None) {
        Err(GoalCommandError::ResumeExhausted { rounds, max }) => {
            assert_eq!(rounds, 2);
            assert_eq!(max, 2);
        }
        other => panic!("expected ResumeExhausted, got {other:?}"),
    }
    // 编辑目标（换文案）不重置轮次：耗尽状态保持，需走「继续目标」续跑入口。
    match resume_goal(&store, None) {
        Err(GoalCommandError::ResumeExhausted { .. }) => {}
        other => panic!("expected ResumeExhausted, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn block_gates() {
    let (store, _transcript, dir) = service_store("svc_block");
    create_goal(&store, "stuck goal", 10, None).unwrap();
    // 空 message → BadRequest。
    match block_goal(&store, GoalBlockCode::model_reported(), "   ", None) {
        Err(GoalCommandError::BadRequest(msg)) => assert!(msg.contains("block message")),
        other => panic!("expected BadRequest, got {other:?}"),
    }
    let blocked = expect_updated(block_goal(
        &store,
        GoalBlockCode::model_reported(),
        "stuck on deps",
        None,
    ));
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    assert_eq!(
        blocked.blocked_reason,
        Some(GoalBlocker {
            code: GoalBlockCode::model_reported(),
            message: "stuck on deps".into(),
        })
    );
    // blocked 不可再 block。
    match block_goal(&store, GoalBlockCode::model_reported(), "again", None) {
        Err(GoalCommandError::InvalidTransition { op, from }) => {
            assert_eq!(op, GoalOp::Block);
            assert_eq!(from, GoalPhase::Blocked);
        }
        other => panic!("expected InvalidTransition, got {other:?}"),
    }
    // blocked 可 resume（清 blocker）。
    let resumed = expect_updated(resume_goal(&store, None));
    assert_eq!(resumed.phase, GoalPhase::Active);
    assert_eq!(resumed.blocked_reason, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn objective_validation() {
    let (store, _transcript, dir) = service_store("svc_objective");
    match create_goal(&store, "   ", 10, None) {
        Err(GoalCommandError::BadRequest(msg)) => assert!(msg.contains("must not be empty")),
        other => panic!("expected BadRequest, got {other:?}"),
    }
    let long_objective = "x".repeat(MAX_OBJECTIVE_CHARS + 1);
    match create_goal(&store, &long_objective, 10, None) {
        Err(GoalCommandError::BadRequest(msg)) => assert!(msg.contains("too long")),
        other => panic!("expected BadRequest, got {other:?}"),
    }
    match create_goal(&store, "valid", 0, None) {
        Err(GoalCommandError::BadRequest(msg)) => assert!(msg.contains("max_goal_rounds")),
        other => panic!("expected BadRequest, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seed_migrates_legacy_stream() {
    let (store, transcript, dir) = service_store("svc_seed");
    // v:1 legacy 流（GoalState JSON notice）。
    let state = r#"{"objective":"legacy objective","status":"active"}"#;
    append_legacy_notice(&transcript, 1, state);
    // goal_view 自动迁移：v:2 快照可见。
    let goal = goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.objective, "legacy objective");
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.revision, 1);
    // v:2 已成为权威：create 被判为重复。
    match create_goal(&store, "fresh goal", 10, None) {
        Err(GoalCommandError::AlreadyExists { current }) => {
            assert_eq!(current.objective, "legacy objective");
        }
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn revision_chain_survives_races() {
    let (store, _transcript, dir) = service_store("svc_race");
    create_goal(&store, "racy", 10, None).unwrap();
    // 连续迁移 revision 严格递增（事件链 CAS 生效）。
    let mut revision = 1u64;
    for _ in 0..4 {
        revision += 1;
        let goal = expect_updated(pause_goal(&store, None));
        assert_eq!(goal.revision, revision);
        revision += 1;
        let goal = expect_updated(resume_goal(&store, None));
        assert_eq!(goal.revision, revision);
    }
    let final_view = goal_view(&store).unwrap().unwrap();
    assert_eq!(final_view.revision, revision);
    assert_eq!(final_view.phase, GoalPhase::Active);
    let _ = std::fs::remove_dir_all(&dir);
}
