//! `goal` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 v:2 事件流的严格回放（wire 精确性 / 迁移白名单 / revision CAS /
//! 轮次派生）与 GoalStore 的 fold / commit 原语。

/// v:1 payload 字面量（迁移 seed 的输入形态）。
fn v1_payload(objective: &str, status: &str, reason: Option<&str>) -> String {
    match reason {
        Some(reason) => format!(
            r#"{{"objective":"{objective}","status":"{status}","last_block_reason":"{reason}"}}"#
        ),
        None => format!(r#"{{"objective":"{objective}","status":"{status}"}}"#),
    }
}
use super::*;
use crate::transcript::{item_to_line, TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole, TranscriptSource};

/// 临时 transcript 目录（按测试名隔离，避免并发冲突）。
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_goal_{}_{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 构造 notice 行（goal_change 事件载体）。
fn notice_line(seq: usize, payload: &str) -> String {
    let item = TranscriptItem {
        item_type: "notice".into(),
        uuid: Some(format!("n{seq}")),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::Notice,
            content: vec![TranscriptBlock::Text { text: payload.to_string() }],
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
    item_to_line(&item).unwrap()
}

/// 构造带 goal 来源的 user 轮次行。
fn goal_round_line(seq: usize, goal_id: &str, round: u32) -> String {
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
    item_to_line(&item).unwrap()
}

/// 事件 → notice 行。
fn event_line(seq: usize, event: &GoalEvent) -> String {
    notice_line(seq, &serde_json::to_string(event).unwrap())
}

/// 折叠给定行序列（写临时文件后调用 fold_goal_transcript）。
fn fold_lines(name: &str, lines: &[String]) -> Result<GoalFold, GoalError> {
    let dir = temp_dir(name);
    let path = dir.join("t.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let result = fold_goal_transcript(&path);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// 快照事件便捷构造。
fn snap(op: GoalOp, goal: &GoalSnapshot) -> GoalEvent {
    GoalEvent::Snapshot { op, goal: goal.clone(), ts: 0 }
}

#[test]
fn fold_missing_file_yields_empty() {
    let dir = temp_dir("missing");
    let fold = fold_goal_transcript(&dir.join("absent.jsonl")).unwrap();
    assert!(fold.snapshot().is_none());
    assert_eq!(fold.rounds_started(), 0);
    assert!(!fold.legacy_payload_seen());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wire_roundtrip_snapshot_and_clear() {
    let goal = GoalSnapshot::create("build it", 256);
    let event = snap(GoalOp::Create, &goal);
    let payload = serde_json::to_string(&event).unwrap();
    // wire 精确形态：v/op/goal/ts 四字段。
    let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let obj = value.as_object().unwrap();
    assert_eq!(obj.len(), 4);
    assert_eq!(obj["v"], 2);
    assert_eq!(obj["op"], "create");
    assert_eq!(obj["ts"], 0);
    // 解析回内存形态。
    match parse_goal_event_payload(&payload).unwrap() {
        ParsedGoalEvent::V2(parsed) => assert_eq!(parsed, event),
        ParsedGoalEvent::Legacy => panic!("应为 v:2 事件"),
    }
    // clear 形态。
    let clear = GoalEvent::Clear { cleared: goal.goal_ref(), ts: 7 };
    let payload = serde_json::to_string(&clear).unwrap();
    let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(value["op"], "clear");
    assert_eq!(value["v"], 2);
    match parse_goal_event_payload(&payload).unwrap() {
        ParsedGoalEvent::V2(parsed) => assert_eq!(parsed, clear),
        ParsedGoalEvent::Legacy => panic!("应为 v:2 事件"),
    }
}

#[test]
fn fold_full_sequence() {
    let goal = GoalSnapshot::create("ship it", 256);
    let id = goal.id.as_str().to_string();
    let mut paused = goal.clone();
    paused.revision = 2;
    paused.phase = GoalPhase::Paused;
    let mut resumed = paused.clone();
    resumed.revision = 3;
    resumed.phase = GoalPhase::Active;
    let mut blocked = resumed.clone();
    blocked.revision = 4;
    blocked.phase = GoalPhase::Blocked;
    blocked.blocked_reason = Some(GoalBlocker {
        code: GoalBlockCode::round_limit(),
        message: "round limit reached".into(),
    });
    let mut unblocked = blocked.clone();
    unblocked.revision = 5;
    unblocked.phase = GoalPhase::Active;
    unblocked.blocked_reason = None;
    let mut done = unblocked.clone();
    done.revision = 6;
    done.phase = GoalPhase::Complete;

    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        goal_round_line(2, &id, 1),
        goal_round_line(3, &id, 2),
        event_line(4, &snap(GoalOp::Pause, &paused)),
        event_line(5, &snap(GoalOp::Resume, &resumed)),
        goal_round_line(6, &id, 3),
        event_line(7, &snap(GoalOp::Block, &blocked)),
        event_line(8, &snap(GoalOp::Resume, &unblocked)),
        goal_round_line(9, &id, 4),
        event_line(10, &snap(GoalOp::Complete, &done)),
        event_line(11, &GoalEvent::Clear { cleared: done.goal_ref(), ts: 0 }),
    ];
    let fold = fold_lines("full", &lines).unwrap();
    // clear 后：无目标、轮次重置。
    assert!(fold.snapshot().is_none());
    assert_eq!(fold.rounds_started(), 0);
    assert!(!fold.legacy_payload_seen());
}

#[test]
fn fold_tracks_rounds_and_goal_ref() {
    let goal = GoalSnapshot::create("ship it", 4);
    let id = goal.id.as_str().to_string();
    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        goal_round_line(2, &id, 1),
        goal_round_line(3, &id, 2),
    ];
    let fold = fold_lines("track", &lines).unwrap();
    assert_eq!(fold.snapshot().unwrap().objective, "ship it");
    assert_eq!(fold.goal_ref().unwrap(), GoalRef { id: goal.id, revision: 1 });
    assert_eq!(fold.rounds_started(), 2);
    assert!(!fold.rounds_exhausted());
    // 第 4 轮后耗尽（max=4）。
    let lines = [
        lines[0].clone(),
        goal_round_line(4, &id, 1),
        goal_round_line(5, &id, 2),
        goal_round_line(6, &id, 3),
        goal_round_line(7, &id, 4),
    ];
    let fold = fold_lines("track4", &lines).unwrap();
    assert_eq!(fold.rounds_started(), 4);
    assert!(fold.rounds_exhausted());
}

#[test]
fn fold_marks_legacy_payload() {
    let dir = temp_dir("legacy");
    let path = dir.join("t.jsonl");
    let legacy_goal = r#"{"objective":"old","status":"active","tokens_used":3,"turns_executed":2}"#;
    let lines = [
        notice_line(1, legacy_goal),
        notice_line(2, "null"),
        // v:2 正常事件在 legacy 之后仍被接受（迁移期可共存）。
        event_line(3, &snap(GoalOp::Create, &GoalSnapshot::create("new", 8))),
    ];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let fold = fold_goal_transcript(&path).unwrap();
    assert!(fold.legacy_payload_seen());
    assert_eq!(fold.snapshot().unwrap().objective, "new");
    assert_eq!(fold.snapshot().unwrap().revision, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fold_rejects_malformed_input() {
    // 非 JSON 行。
    let err = fold_lines("bad1", &["{oops".into()]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::MalformedPayload)));
    // v:2 未知 op。
    let payload = r#"{"v":2,"op":"frobnicate","goal":{"id":"goal-x","revision":1,"objective":"a","phase":"active","max_goal_rounds":4},"ts":0}"#;
    let err = fold_lines("bad2", &[notice_line(1, payload)]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::UnknownOp(op)) if op == "frobnicate"));
    // v:2 事件多余字段（deny_unknown_fields）。
    let payload = r#"{"v":2,"op":"clear","cleared":{"id":"goal-x","revision":1},"ts":0,"extra":true}"#;
    let err = fold_lines("bad3", &[notice_line(1, payload)]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::MalformedPayload)));
    // 快照多余字段。
    let payload = r#"{"v":2,"op":"create","goal":{"id":"goal-x","revision":1,"objective":"a","phase":"active","max_goal_rounds":4,"tokens_used":1},"ts":0}"#;
    let err = fold_lines("bad4", &[notice_line(1, payload)]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::MalformedPayload)));
    // 不支持的版本。
    let payload = r#"{"v":3,"op":"clear","cleared":{"id":"goal-x","revision":1},"ts":0}"#;
    let err = fold_lines("bad5", &[notice_line(1, payload)]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::UnsupportedVersion(3))));
    // 无 v 无 objective 的对象。
    let err = fold_lines("bad6", &[notice_line(1, r#"{"foo":1}"#)]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::MissingField("v"))));
    // 非对象 payload。
    let err = fold_lines("bad7", &[notice_line(1, "[1,2]")]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::MalformedPayload)));
}

#[test]
fn create_gate_rules() {
    let goal = GoalSnapshot::create("first", 8);
    let id = goal.id.as_str().to_string();
    // 活跃目标存在时 create → DuplicateGoal。
    let second = GoalSnapshot::create("second", 8);
    let err = fold_lines("dup", &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Create, &second))])
        .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::DuplicateGoal)));
    // revision != 1 → RevisionGap。
    let mut bad = GoalSnapshot::create("bad", 8);
    bad.revision = 2;
    let err = fold_lines("rev", &[event_line(1, &snap(GoalOp::Create, &bad))]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::RevisionGap { expected: 1, found: 2 })));
    // create 产物相位非 active → InvalidTransition。
    let mut paused_create = GoalSnapshot::create("paused", 8);
    paused_create.phase = GoalPhase::Paused;
    let err = fold_lines("phase", &[event_line(1, &snap(GoalOp::Create, &paused_create))]).unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::InvalidTransition { op: GoalOp::Create, .. })
    ));
    // 空 objective / max=0。
    let mut empty = GoalSnapshot::create("  ", 8);
    let err = fold_lines("obj", &[event_line(1, &snap(GoalOp::Create, &empty))]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::EmptyObjective)));
    let mut zero = GoalSnapshot::create("ok", 0);
    zero.objective = "ok".into();
    let err = fold_lines("max", &[event_line(1, &snap(GoalOp::Create, &zero))]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::InvalidMaxRounds)));
    let _ = &mut empty;
    let _ = &mut paused_create;
    // id 复用（跨 complete + clear）→ GoalIdReuse。
    let mut done = goal.clone();
    done.revision = 2;
    done.phase = GoalPhase::Complete;
    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        event_line(2, &snap(GoalOp::Complete, &done)),
        event_line(3, &GoalEvent::Clear { cleared: done.goal_ref(), ts: 0 }),
        event_line(4, &snap(GoalOp::Create, &GoalSnapshot { id: goal.id.clone(), ..GoalSnapshot::create("again", 8) })),
    ];
    let err = fold_lines("reuse", &lines).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::GoalIdReuse)));
    let _ = id;
}

#[test]
fn create_may_cover_completed_goal() {
    let goal = GoalSnapshot::create("first", 8);
    let mut done = goal.clone();
    done.revision = 2;
    done.phase = GoalPhase::Complete;
    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        event_line(2, &snap(GoalOp::Complete, &done)),
        // 覆盖 completed：新 id、revision=1。
        event_line(3, &snap(GoalOp::Create, &GoalSnapshot::create("second round", 8))),
    ];
    let fold = fold_lines("cover", &lines).unwrap();
    assert_eq!(fold.snapshot().unwrap().objective, "second round");
    assert_eq!(fold.rounds_started(), 0);
}

#[test]
fn transition_gate_rules() {
    let goal = GoalSnapshot::create("g", 8);
    // 无目标时变更 → MissingGoal。
    let err = fold_lines("none", &[event_line(1, &snap(GoalOp::Edit, &goal))]).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::MissingGoal)));
    // id 不匹配 → IdMismatch。
    let other = GoalSnapshot::create("other", 8);
    let mut next = other;
    next.revision = 2;
    let err = fold_lines(
        "idm",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Edit, &next))],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::IdMismatch)));
    // revision gap → RevisionGap（CAS）。
    let mut skip = goal.clone();
    skip.revision = 3;
    let err = fold_lines(
        "gap",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Edit, &skip))],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::RevisionGap { expected: 2, found: 3 })));
    // pause 非 active → InvalidTransition。
    let mut paused = goal.clone();
    paused.revision = 2;
    paused.phase = GoalPhase::Paused;
    let mut paused2 = paused.clone();
    paused2.revision = 3;
    let err = fold_lines(
        "pause2",
        &[
            event_line(1, &snap(GoalOp::Create, &goal)),
            event_line(2, &snap(GoalOp::Pause, &paused)),
            event_line(3, &snap(GoalOp::Pause, &paused2)),
        ],
    )
    .unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::InvalidTransition { op: GoalOp::Pause, from: GoalPhase::Paused, to: GoalPhase::Paused })
    ));
    // edit 改相位 → InvalidTransition。
    let err = fold_lines(
        "editp",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Edit, &paused))],
    )
    .unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::InvalidTransition { op: GoalOp::Edit, .. })
    ));
    // complete 已 complete → InvalidTransition。
    let mut done = goal.clone();
    done.revision = 2;
    done.phase = GoalPhase::Complete;
    let mut done2 = done.clone();
    done2.revision = 3;
    let err = fold_lines(
        "comp2",
        &[
            event_line(1, &snap(GoalOp::Create, &goal)),
            event_line(2, &snap(GoalOp::Complete, &done)),
            event_line(3, &snap(GoalOp::Complete, &done2)),
        ],
    )
    .unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::InvalidTransition { op: GoalOp::Complete, .. })
    ));
    // resume complete 目标 → InvalidTransition。
    let mut revived = done2;
    revived.revision = 3;
    revived.phase = GoalPhase::Active;
    let err = fold_lines(
        "resc",
        &[
            event_line(1, &snap(GoalOp::Create, &goal)),
            event_line(2, &snap(GoalOp::Complete, &done)),
            event_line(3, &snap(GoalOp::Resume, &revived)),
        ],
    )
    .unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::InvalidTransition { op: GoalOp::Resume, .. })
    ));
}

#[test]
fn block_gate_rules() {
    let goal = GoalSnapshot::create("g", 8);
    // Block 无 blocked_reason → BlockerMismatch。
    let mut blocked = goal.clone();
    blocked.revision = 2;
    blocked.phase = GoalPhase::Blocked;
    let err = fold_lines(
        "bnr",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Block, &blocked))],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::BlockerMismatch)));
    // 空 message → EmptyBlockMessage。
    let mut blocked_msg = blocked.clone();
    blocked_msg.blocked_reason = Some(GoalBlocker {
        code: GoalBlockCode::turn_error(),
        message: "  ".into(),
    });
    let err = fold_lines(
        "bmsg",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Block, &blocked_msg))],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::EmptyBlockMessage)));
    // 非 kebab code → BadBlockCode。
    let mut blocked_code = blocked;
    blocked_code.blocked_reason = Some(GoalBlocker {
        code: GoalBlockCode("Bad_Code".into()),
        message: "boom".into(),
    });
    let err = fold_lines(
        "bcode",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Block, &blocked_code))],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::BadBlockCode(code)) if code == "Bad_Code"));
    // 非 active 相位 block → InvalidTransition。
    let mut paused = goal.clone();
    paused.revision = 2;
    paused.phase = GoalPhase::Paused;
    let mut blocked2 = paused.clone();
    blocked2.revision = 3;
    blocked2.phase = GoalPhase::Blocked;
    blocked2.blocked_reason = Some(GoalBlocker {
        code: GoalBlockCode::turn_error(),
        message: "boom".into(),
    });
    let err = fold_lines(
        "bphase",
        &[
            event_line(1, &snap(GoalOp::Create, &goal)),
            event_line(2, &snap(GoalOp::Pause, &paused)),
            event_line(3, &snap(GoalOp::Block, &blocked2)),
        ],
    )
    .unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::InvalidTransition { op: GoalOp::Block, .. })
    ));
    // Pause 快照（相位 paused）错误携带 blocked_reason → BlockerMismatch（非 Block 不得携带）。
    let mut paused_carry = paused;
    paused_carry.blocked_reason = Some(GoalBlocker {
        code: GoalBlockCode::turn_error(),
        message: "boom".into(),
    });
    let err = fold_lines(
        "bcarry",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &snap(GoalOp::Pause, &paused_carry))],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::BlockerMismatch)));
}

#[test]
fn resume_exhausted_gate() {
    let goal = GoalSnapshot::create("g", 2);
    let id = goal.id.as_str().to_string();
    let mut resumed = goal.clone();
    resumed.revision = 2;
    let mut resumed2 = resumed.clone();
    resumed2.revision = 3;
    // rounds(2) >= max(2) → ResumeExhausted。
    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        goal_round_line(2, &id, 1),
        goal_round_line(3, &id, 2),
        event_line(4, &snap(GoalOp::Resume, &resumed)),
    ];
    let err = fold_lines("exh", &lines).unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::ResumeExhausted { rounds: 2, max: 2 })));
    // edit 提上限后可 resume（rounds 不变）。
    let mut raised = goal.clone();
    raised.revision = 2;
    raised.max_goal_rounds = 4;
    let mut resumed3 = raised.clone();
    resumed3.revision = 3;
    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        goal_round_line(2, &id, 1),
        goal_round_line(3, &id, 2),
        event_line(4, &snap(GoalOp::Edit, &raised)),
        event_line(5, &snap(GoalOp::Resume, &resumed3)),
    ];
    let fold = fold_lines("raise", &lines).unwrap();
    assert_eq!(fold.snapshot().unwrap().max_goal_rounds, 4);
    assert_eq!(fold.rounds_started(), 2);
    assert!(!fold.rounds_exhausted());
    let _ = resumed2;
}

#[test]
fn clear_requires_matching_ref() {
    let goal = GoalSnapshot::create("g", 8);
    // 无目标 clear → ClearWithoutGoal。
    let err = fold_lines(&format!("cw{}", goal.revision), &[event_line(1, &GoalEvent::Clear { cleared: goal.goal_ref(), ts: 0 })])
        .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::ClearWithoutGoal)));
    // ref 不符 → RefMismatch。
    let mut stale = goal.goal_ref();
    stale.revision = 9;
    let err = fold_lines(
        "refmis",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &GoalEvent::Clear { cleared: stale, ts: 0 })],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::RefMismatch)));
    // 匹配 ref → 成功。
    let fold = fold_lines(
        "refok",
        &[event_line(1, &snap(GoalOp::Create, &goal)), event_line(2, &GoalEvent::Clear { cleared: goal.goal_ref(), ts: 0 })],
    )
    .unwrap();
    assert!(fold.snapshot().is_none());
}

#[test]
fn round_derivation_rules() {
    let goal = GoalSnapshot::create("g", 8);
    let id = goal.id.as_str().to_string();
    // 孤儿轮次（无目标）→ OrphanRound。
    let err = fold_lines("orphan", &[goal_round_line(1, &id, 1)]).unwrap_err();
    assert!(matches!(
        err,
        GoalError::Corrupt(GoalRejection::OrphanRound { goal_id, round: 1 }) if goal_id == id
    ));
    // 跳号 → RoundsJump。
    let err = fold_lines(
        "jump",
        &[event_line(1, &snap(GoalOp::Create, &goal)), goal_round_line(2, &id, 2)],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::RoundsJump { expected: 1, found: 2 })));
    // id 不匹配 → IdMismatch。
    let err = fold_lines(
        "rid",
        &[event_line(1, &snap(GoalOp::Create, &goal)), goal_round_line(2, "goal-other", 1)],
    )
    .unwrap_err();
    assert!(matches!(err, GoalError::Corrupt(GoalRejection::IdMismatch)));
    // clear → create 后轮次重置（新一轮从 1 开始）。
    let second = GoalSnapshot::create("g2", 8);
    let second_id = second.id.as_str().to_string();
    let mut done = goal.clone();
    done.revision = 2;
    done.phase = GoalPhase::Complete;
    let lines = [
        event_line(1, &snap(GoalOp::Create, &goal)),
        goal_round_line(2, &id, 1),
        goal_round_line(3, &id, 2),
        event_line(4, &snap(GoalOp::Complete, &done)),
        event_line(5, &GoalEvent::Clear { cleared: done.goal_ref(), ts: 0 }),
        event_line(6, &snap(GoalOp::Create, &second)),
        goal_round_line(7, &second_id, 1),
    ];
    let fold = fold_lines("reset", &lines).unwrap();
    assert_eq!(fold.rounds_started(), 1);
    assert_eq!(fold.snapshot().unwrap().id.as_str(), second_id);
}

#[test]
fn block_code_validation() {
    assert!(GoalBlockCode::parse("round-limit").is_ok());
    assert!(GoalBlockCode::parse("model-reported").is_ok());
    assert!(GoalBlockCode::parse("a1-b2").is_ok());
    assert!(GoalBlockCode::parse("").is_err());
    assert!(GoalBlockCode::parse("Bad").is_err());
    assert!(GoalBlockCode::parse("bad_code").is_err());
    assert!(GoalBlockCode::parse("-bad").is_err());
    assert!(GoalBlockCode::parse("bad-").is_err());
    assert!(GoalBlockCode::parse("bad--code").is_err());
}

#[test]
fn commit_create_and_readback() {
    let dir = temp_dir("commit1");
    let store = GoalStore::new_in(&crate::transcript::partition::UserPartition::public(&dir), std::path::Path::new("/tmp/goal-ws"), Some("s1"));
    let transcript = store.transcript_path.clone().unwrap();
    // 无目标时 edit → Denied(MissingGoal)。
    let err = store
        .commit(|_| {
            Ok(Some(GoalTransition::Snapshot {
                op: GoalOp::Edit,
                goal: GoalSnapshot::create("x", 8),
            }))
        })
        .unwrap_err();
    assert!(matches!(err, GoalError::Denied(GoalRejection::MissingGoal)));
    // create → Applied，读回一致。
    let outcome = store
        .commit(|_| {
            Ok(Some(GoalTransition::Snapshot {
                op: GoalOp::Create,
                goal: GoalSnapshot::create("committed", 8),
            }))
        })
        .unwrap();
    let GoalCommitOutcome::Applied { event } = outcome else {
        panic!("应落盘");
    };
    let GoalEvent::Snapshot { op: GoalOp::Create, goal, .. } = &event else {
        panic!("应为快照事件");
    };
    // fold 读回。
    let fold = store.fold().unwrap();
    assert_eq!(fold.snapshot().unwrap(), goal);
    assert_eq!(fold.snapshot().unwrap().objective, "committed");
    // 便捷投影一致。
    assert_eq!(store.snapshot().unwrap().as_ref().map(|s| s.id.clone()), Some(goal.id.clone()));
    let _ = transcript;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn commit_cas_and_unchanged() {
    let dir = temp_dir("commit2");
    let store = GoalStore::new_in(&crate::transcript::partition::UserPartition::public(&dir), std::path::Path::new("/tmp/goal-ws"), Some("s2"));
    let transcript = store.transcript_path.clone().unwrap();
    let count_lines = || -> usize {
        std::fs::read_to_string(&transcript).unwrap().lines().filter(|l| !l.trim().is_empty()).count()
    };
    // 提交 create（产物 revision=1）。
    let goal = store
        .commit(|_| {
            Ok(Some(GoalTransition::Snapshot {
                op: GoalOp::Create,
                goal: GoalSnapshot::create("cas", 8),
            }))
        })
        .unwrap();
    let GoalCommitOutcome::Applied { event } = goal else {
        panic!("应落盘");
    };
    let GoalEvent::Snapshot { goal: created, .. } = event else {
        panic!("应为快照事件");
    };
    assert_eq!(count_lines(), 1);
    // 基于最新 fold 构造 edit（revision 2）→ 成功。
    let outcome = store
        .commit(|fold| {
            let cur = fold.snapshot().unwrap();
            let mut next = cur.clone();
            next.revision += 1;
            next.objective = "edited".into();
            Ok(Some(GoalTransition::Snapshot { op: GoalOp::Edit, goal: next }))
        })
        .unwrap();
    assert!(matches!(outcome, GoalCommitOutcome::Applied { .. }));
    assert_eq!(count_lines(), 2);
    // 陈旧 CAS：另一次 edit 仍以 revision 2 为产物（当前已是 2→3? 不——上面 edit 产物 revision=2，
    // 此处再次构造 revision=2 产物 → RevisionGap 期望 3）。
    let stale = created;
    let err = store
        .commit(move |_| {
            let mut next = stale;
            next.revision = 2;
            next.objective = "stale".into();
            Ok(Some(GoalTransition::Snapshot { op: GoalOp::Edit, goal: next }))
        })
        .unwrap_err();
    assert!(matches!(err, GoalError::Denied(GoalRejection::RevisionGap { expected: 3, found: 2 })));
    assert_eq!(count_lines(), 2, "拒绝时不应落盘");
    // Unchanged：transition 返回 None → 不落盘。
    let outcome = store.commit(|_| Ok(None)).unwrap();
    assert!(matches!(outcome, GoalCommitOutcome::Unchanged));
    assert_eq!(count_lines(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn commit_blocked_roundtrip() {
    let dir = temp_dir("commit3");
    let store = GoalStore::new_in(&crate::transcript::partition::UserPartition::public(&dir), std::path::Path::new("/tmp/goal-ws"), Some("s3"));
    store
        .commit(|_| {
            Ok(Some(GoalTransition::Snapshot {
                op: GoalOp::Create,
                goal: GoalSnapshot::create("block me", 8),
            }))
        })
        .unwrap();
    // block → blocked + blocker。
    let outcome = store
        .commit(|fold| {
            let mut next = fold.snapshot().unwrap().clone();
            next.revision += 1;
            next.phase = GoalPhase::Blocked;
            next.blocked_reason = Some(GoalBlocker {
                code: GoalBlockCode::model_reported(),
                message: "missing dependency".into(),
            });
            Ok(Some(GoalTransition::Snapshot { op: GoalOp::Block, goal: next }))
        })
        .unwrap();
    let GoalCommitOutcome::Applied { event } = outcome else {
        panic!("应落盘");
    };
    let GoalEvent::Snapshot { goal, .. } = event else {
        panic!("应为快照事件");
    };
    assert_eq!(goal.phase, GoalPhase::Blocked);
    assert_eq!(goal.blocked_reason.as_ref().unwrap().code, GoalBlockCode::model_reported());
    // fold 读回 blocker（skip_serializing_if None 序列化/反序列化对称）。
    let fold = store.fold().unwrap();
    assert_eq!(fold.snapshot().unwrap(), &goal);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区级 GoalStore（无会话绑定）拒绝事件流操作。
#[test]
fn workspace_store_has_no_event_authority() {
    let dir = temp_dir("nosess");
    #[allow(deprecated)]
    let store = GoalStore::new(&dir, std::path::Path::new("/tmp/goal-ws"), None);
    assert!(matches!(store.fold(), Err(GoalError::NoSession)));
    assert!(matches!(
        store.commit(|_| Ok(None)),
        Err(GoalError::NoSession)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn goal_id_format_and_uniqueness() {
    let a = GoalId::generate();
    let b = GoalId::generate();
    assert_ne!(a, b);
    assert!(a.as_str().starts_with("goal-"));
    // serde transparent：wire 中为纯字符串。
    let value = serde_json::to_value(&a).unwrap();
    assert!(value.is_string());
    let back: GoalId = serde_json::from_value(value).unwrap();
    assert_eq!(back, a);
}

// ---------- v2_event_seen 标志 ----------

#[test]
fn v2_event_seen_flag_tracks_event_kind() {
    let goal = GoalSnapshot::create("flag", 8);
    // 纯 v:2 流 → true。
    let fold = fold_lines("v2seen1", &[event_line(1, &snap(GoalOp::Create, &goal))]).unwrap();
    assert!(fold.v2_event_seen());
    // 纯 legacy 流 → false（payload_seen=true）。
    let fold = fold_lines(
        "v2seen2",
        &[notice_line(1, &v1_payload("legacy", "active", None))],
    )
    .unwrap();
    assert!(!fold.v2_event_seen());
    assert!(fold.legacy_payload_seen());
    // v:2 create + clear + 尾部 v:1 junk → true（junk 不复位标志）。
    let clear = GoalEvent::Clear { cleared: goal.goal_ref(), ts: 0 };
    let fold = fold_lines(
        "v2seen3",
        &[
            event_line(1, &snap(GoalOp::Create, &goal)),
            event_line(2, &clear),
            notice_line(3, &v1_payload("legacy", "active", None)),
        ],
    )
    .unwrap();
    assert!(fold.v2_event_seen());
    assert!(fold.snapshot().is_none(), "tombstone 后快照为空");
}

// ---------- seed_legacy：会话流 v:1 转写 ----------

/// 构造带 v:1 payload 流的会话绑定 store（返回 store、transcript 路径与临时目录）。
fn seeded_store(name: &str, payload: &str) -> (GoalStore, PathBuf, PathBuf) {
    let dir = temp_dir(name);
    let store = GoalStore::new_in(
        &crate::transcript::partition::UserPartition::public(&dir),
        std::path::Path::new("/tmp/goal-seed-ws"),
        Some(name),
    );
    let transcript = store.transcript_path.clone().unwrap();
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(&transcript, format!("{}\n", notice_line(1, payload))).unwrap();
    (store, transcript, dir)
}

fn count_goal_lines(transcript: &Path) -> usize {
    std::fs::read_to_string(transcript)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count()
}

#[test]
fn seed_legacy_converts_active_state() {
    let (store, transcript, dir) = seeded_store("seed_active", &v1_payload("migrate me", "active", None));
    store.seed_legacy().unwrap();
    let fold = store.fold().unwrap();
    let snap = fold.snapshot().unwrap();
    assert_eq!(snap.objective, "migrate me");
    assert_eq!(snap.phase, GoalPhase::Active);
    assert_eq!(snap.revision, 1);
    assert!(fold.v2_event_seen());
    // 幂等：再次 seed 不追加。
    let before = count_goal_lines(&transcript);
    store.seed_legacy().unwrap();
    assert_eq!(count_goal_lines(&transcript), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seed_legacy_maps_terminal_states() {
    // Paused → create + pause。
    let (store, _, dir) = seeded_store("seed_paused", &v1_payload("paused", "paused", None));
    store.seed_legacy().unwrap();
    let fold = store.fold().unwrap();
    assert_eq!(fold.snapshot().unwrap().phase, GoalPhase::Paused);
    assert_eq!(fold.snapshot().unwrap().revision, 2);
    let _ = std::fs::remove_dir_all(&dir);

    // MaxTurns → block(round-limit)。
    let (store, _, dir) = seeded_store("seed_maxed", &v1_payload("maxed", "max_turns", None));
    store.seed_legacy().unwrap();
    let snap = store.snapshot().unwrap().unwrap();
    assert_eq!(snap.phase, GoalPhase::Blocked);
    assert_eq!(snap.blocked_reason.as_ref().unwrap().code.as_str(), "round-limit");
    assert_eq!(snap.max_goal_rounds, crate::transcript::goal::legacy::MAX_GOAL_TURNS);
    let _ = std::fs::remove_dir_all(&dir);

    // Complete → create + complete。
    let (store, _, dir) = seeded_store("seed_complete", &v1_payload("done", "complete", None));
    store.seed_legacy().unwrap();
    let snap = store.snapshot().unwrap().unwrap();
    assert_eq!(snap.phase, GoalPhase::Complete);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seed_legacy_blocked_carries_reason() {
    let (store, _, dir) = seeded_store(
        "seed_blocked",
        &v1_payload("blocked", "blocked", Some("stuck on deps")),
    );
    store.seed_legacy().unwrap();
    let snap = store.snapshot().unwrap().unwrap();
    assert_eq!(snap.phase, GoalPhase::Blocked);
    let reason = snap.blocked_reason.unwrap();
    assert_eq!(reason.code.as_str(), "model-reported");
    assert_eq!(reason.message, "stuck on deps");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seed_legacy_never_reveals_cleared_goal() {
    // 流尾为 v:1 `null` tombstone（已清除）：seed 后无快照。
    let dir = temp_dir("seed_null");
    let store = GoalStore::new_in(
        &crate::transcript::partition::UserPartition::public(&dir),
        std::path::Path::new("/tmp/goal-seed-ws"),
        Some("seed_null"),
    );
    let transcript = store.transcript_path.clone().unwrap();
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(&transcript, format!("{}\n", notice_line(1, "null"))).unwrap();
    store.seed_legacy().unwrap();
    assert!(store.snapshot().unwrap().is_none());
    assert!(!fold_goal_transcript(&transcript).unwrap().v2_event_seen());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seed_legacy_skips_when_v2_present() {
    // v:2 create + 尾部 v:1 junk：seed 跳过（不复活、不转写 junk）。
    let goal = GoalSnapshot::create("authoritative", 8);
    let dir = temp_dir("seed_v2skip");
    let store = GoalStore::new_in(
        &crate::transcript::partition::UserPartition::public(&dir),
        std::path::Path::new("/tmp/goal-seed-ws"),
        Some("seed_v2skip"),
    );
    let transcript = store.transcript_path.clone().unwrap();
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let mut lines = vec![event_line(1, &snap(GoalOp::Create, &goal))];
    lines.push(notice_line(2, &v1_payload("junk", "active", None)));
    std::fs::write(&transcript, format!("{}\n", lines.join("\n"))).unwrap();
    store.seed_legacy().unwrap();
    let fold = store.fold().unwrap();
    assert_eq!(fold.snapshot().unwrap().objective, "authoritative");
    assert_eq!(count_goal_lines(&transcript), 2, "seed 不应追加");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------- seed_legacy：工作区 goal.json 归属导入 ----------

#[test]
fn seed_legacy_imports_workspace_goal_json() {
    let dir = temp_dir("seed_ws");
    let store = GoalStore::new_in(
        &crate::transcript::partition::UserPartition::public(&dir),
        std::path::Path::new("/tmp/goal-seed-ws"),
        Some("sid_ws"),
    );
    let transcript = store.transcript_path.clone().unwrap();
    let base = transcript.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&base).unwrap();
    let ws_goal = base.join("goal.json");
    std::fs::write(&ws_goal, v1_payload("workspace goal", "active", None)).unwrap();
    store.seed_legacy().unwrap();
    // 导入为 v:2 create 事件。
    let snap = store.snapshot().unwrap().unwrap();
    assert_eq!(snap.objective, "workspace goal");
    assert_eq!(snap.phase, GoalPhase::Active);
    // 原文件 rename 为一次性标记。
    assert!(!ws_goal.exists());
    assert!(base.join("goal.json.legacy-migrated").exists());
    // 幂等：标记文件存在（流非空）→ 再 seed 不变。
    let before = count_goal_lines(&transcript);
    store.seed_legacy().unwrap();
    assert_eq!(count_goal_lines(&transcript), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seed_legacy_ignores_unparsable_workspace_goal() {
    let dir = temp_dir("seed_ws_bad");
    let store = GoalStore::new_in(
        &crate::transcript::partition::UserPartition::public(&dir),
        std::path::Path::new("/tmp/goal-seed-ws"),
        Some("sid_ws_bad"),
    );
    let transcript = store.transcript_path.clone().unwrap();
    let base = transcript.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("goal.json"), "{not json").unwrap();
    store.seed_legacy().unwrap();
    assert!(store.snapshot().unwrap().is_none());
    assert!(base.join("goal.json").exists(), "不可解析文件保留不动");
    let _ = std::fs::remove_dir_all(&dir);
}
