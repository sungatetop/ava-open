//! `goal_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 Phase 4 的统一动作入口与权限矩阵：create / edit / pause / resume 需
//! `DirectHuman`；complete / blocked 需 `DirectHuman` 或 `GoalRound`；blocked
//! 另需 `rounds_started >= 3`；持久 Paused 不可由模型恢复；goal 轮内终态迁移
//! 追加 wrapup 引导（`<goal_complete>` / `<goal_blocked>`）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU8;
use std::sync::Arc;

use serial_test::serial;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult};
use ava_harness::transcript::goal::{
    GoalBlockCode, GoalPhase, GoalStore, MAX_GOAL_ROUNDS_DEFAULT,
};
use ava_harness::transcript::{
    TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole, TranscriptSource,
    UserPartition,
};
use ava_providers::types::ToolCall;

use super::{CreateGoalTool, GetGoalTool, UpdateGoalTool};
use crate::session_run::TurnSource;

/// 临时存储（会话绑定 transcript 目录已建；临时目录随测试清理）。
fn tmp_store(tag: &str) -> (GoalStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!("ava_goaltool3_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let store = GoalStore::new_in(&UserPartition::public(&dir), Path::new("/tmp/goal-tool-ws"), Some(tag));
    let transcript = store.transcript_path().unwrap().to_path_buf();
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    (store, transcript)
}

/// 权限探针（按 turn 来源初始化）。
fn probe(source: TurnSource) -> Arc<AtomicU8> {
    Arc::new(AtomicU8::new(source as u8))
}

/// 追加带 goal 来源的 user 轮次行（`rounds_started` 的派生载体）。
fn append_goal_round(transcript: &Path, seq: usize, goal_id: &str, round: u32) {
    let item = TranscriptItem {
        item_type: "user".into(),
        uuid: Some(format!("u{seq}")),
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
    let line = serde_json::to_string(&item).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(transcript)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// 执行工具取完整结果（`details` + 内容块）。
async fn run_full(tool: &dyn AgentTool, args: Value) -> Result<AgentToolResult, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map_err(|e| e.message)
}

/// 执行工具取 `details`（结构化结果面）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    run_full(tool, args).await.map(|r| r.details)
}

/// 结果中的纯文本块拼接（wrapup 引导段断言用）。
fn texts(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ava_providers::types::ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
#[serial]
async fn get_goal_none_when_absent() {
    let (store, _) = tmp_store("absent");
    let tool = GetGoalTool::new(store);
    let out = run(&tool, json!({})).await.unwrap();
    assert_eq!(out["goal"], Value::Null);
}

#[tokio::test]
#[serial]
async fn get_goal_returns_v2_snapshot() {
    let (store, _) = tmp_store("snapshot");
    ava_harness::transcript::goal_service::create_goal(&store, "build feature", 64, None).unwrap();
    let tool = GetGoalTool::new(store);
    let out = run(&tool, json!({})).await.unwrap();
    assert_eq!(out["goal"]["objective"], "build feature");
    assert_eq!(out["goal"]["phase"], "Active");
    assert_eq!(out["goal"]["max_goal_rounds"], 64);
    assert_eq!(out["goal"]["revision"], 1);
    assert_eq!(out["goal"]["blocked_reason"], Value::Null);
}

#[tokio::test]
#[serial]
async fn create_goal_persists_objective() {
    let (store, _) = tmp_store("create_default");
    let tool = CreateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let out = run(&tool, json!({ "objective": "  把测试覆盖率提上来  " }))
        .await
        .unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["goal"]["objective"], "把测试覆盖率提上来");
    assert_eq!(out["goal"]["phase"], "Active");
    assert_eq!(
        out["goal"]["max_goal_rounds"],
        MAX_GOAL_ROUNDS_DEFAULT,
        "模型自建目标使用缺省轮次上限"
    );
    let goal = ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.objective, "把测试覆盖率提上来");
}

#[tokio::test]
#[serial]
async fn create_goal_requires_direct_human() {
    // 权限矩阵：无人值守回合（NonHuman / goal 自动续跑轮）不得自建目标。
    for source in [TurnSource::NonHuman, TurnSource::GoalRound] {
        let (store, _) = tmp_store("create_perm");
        let tool = CreateGoalTool::new(store.clone(), probe(source));
        let error = run(&tool, json!({ "objective": "auto" })).await.unwrap_err();
        assert!(error.contains("GOAL_TOOL_REQUIRES_HUMAN"), "{source:?}: {error}");
        assert!(
            ava_harness::transcript::goal_service::goal_view(&store).unwrap().is_none(),
            "{source:?}: 被拒后不得落盘目标"
        );
    }
}

#[tokio::test]
#[serial]
async fn create_goal_rejects_when_active_goal_exists() {
    let (store, _) = tmp_store("create_blocked");
    ava_harness::transcript::goal_service::create_goal(&store, "existing", 4, None).unwrap();
    let tool = CreateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let error = run(&tool, json!({ "objective": "new" })).await.unwrap_err();
    assert!(error.contains("goal already exists"), "{error}");
    let goal = ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.objective, "existing");
}

#[tokio::test]
#[serial]
async fn create_goal_replaces_completed_goal() {
    // 旧目标 complete 后允许新建（覆盖开启新一轮；用户清除亦可）。
    let (store, _) = tmp_store("create_replace");
    ava_harness::transcript::goal_service::create_goal(&store, "old", 4, None).unwrap();
    ava_harness::transcript::goal_service::complete_goal(&store, None).unwrap();
    let tool = CreateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let out = run(&tool, json!({ "objective": "new" })).await.unwrap();
    assert_eq!(out["ok"], true);
    let goal = ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.objective, "new");
    assert_eq!(goal.phase, GoalPhase::Active);
}

#[tokio::test]
#[serial]
async fn create_goal_requires_non_empty_objective() {
    let (store, _) = tmp_store("create_empty");
    let tool = CreateGoalTool::new(store, probe(TurnSource::DirectHuman));
    assert!(run(&tool, json!({})).await.is_err());
    assert!(run(&tool, json!({ "objective": "   " })).await.is_err());
}

#[tokio::test]
#[serial]
async fn create_goal_rejects_overlong_objective() {
    // 长度校验下沉 goal_service（与 routes/goal.rs / ava-cli 同一权威）。
    let (store, _) = tmp_store("create_long");
    let tool = CreateGoalTool::new(store, probe(TurnSource::DirectHuman));
    let objective = "x".repeat(ava_harness::transcript::goal_service::MAX_OBJECTIVE_CHARS + 1);
    assert!(run(&tool, json!({ "objective": objective })).await.is_err());
}

#[tokio::test]
#[serial]
async fn update_complete_allowed_in_goal_round_with_wrapup() {
    // goal 自动续跑轮内可标记完成，且注入 `<goal_complete>` 收尾引导。
    let (store, _) = tmp_store("complete_round");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::GoalRound));
    let result = run_full(&tool, json!({ "action": "complete" })).await.unwrap();
    assert_eq!(result.details["ok"], true);
    assert_eq!(result.details["phase"], "Complete");
    assert_eq!(result.details["goal"]["phase"], "Complete");
    let content = texts(&result);
    assert!(content.contains("<goal_complete>"), "{content}");
    assert_eq!(content.matches("<goal_complete>").count(), 1);
    let goal = ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap();
    assert_eq!(goal.phase, GoalPhase::Complete);
}

#[tokio::test]
#[serial]
async fn update_complete_in_human_turn_has_no_wrapup() {
    // 人类回合内标记完成不需要收尾引导（用户就在场）。
    let (store, _) = tmp_store("complete_human");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let result = run_full(&tool, json!({ "action": "complete" })).await.unwrap();
    assert_eq!(result.details["phase"], "Complete");
    assert!(!texts(&result).contains("<goal_complete>"));
}

#[tokio::test]
#[serial]
async fn update_complete_denied_without_human_or_round() {
    let (store, _) = tmp_store("complete_denied");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::NonHuman));
    let error = run(&tool, json!({ "action": "complete" })).await.unwrap_err();
    assert!(error.contains("GOAL_TOOL_REQUIRES_HUMAN"), "{error}");
    assert_eq!(
        ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap().phase,
        GoalPhase::Active
    );
}

#[tokio::test]
#[serial]
async fn update_blocked_requires_three_rounds() {
    // 防一轮就放弃：rounds_started < 3 时模型自报阻塞被拒。
    let (store, _) = tmp_store("blocked_early");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::GoalRound));
    let error = run(&tool, json!({ "action": "blocked", "reason": "no creds" }))
        .await
        .unwrap_err();
    assert!(error.contains("GOAL_TOOL_BLOCKED_TOO_EARLY"), "{error}");
    assert_eq!(
        ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap().phase,
        GoalPhase::Active
    );
}

#[tokio::test]
#[serial]
async fn update_blocked_after_rounds_marks_resumable() {
    // 满 3 轮后可自报阻塞（model-reported 持久事件），用户 resume 恢复 Active。
    let (store, transcript) = tmp_store("blocked_ok");
    let goal = match ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap() {
        ava_harness::transcript::goal_service::GoalCommandOutcome::Updated(goal) => goal,
        other => panic!("unexpected outcome: {other:?}"),
    };
    for round in 1..=3 {
        append_goal_round(&transcript, round as usize, &goal.id.to_string(), round);
    }
    assert_eq!(store.fold().unwrap().rounds_started(), 3);

    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::GoalRound));
    let result = run_full(&tool, json!({ "action": "blocked", "reason": "no creds" }))
        .await
        .unwrap();
    assert_eq!(result.details["phase"], "Blocked");
    assert_eq!(
        result.details["goal"]["blocked_reason"]["code"],
        GoalBlockCode::model_reported().as_str()
    );
    assert_eq!(
        result.details["goal"]["blocked_reason"]["message"],
        "no creds"
    );
    assert!(texts(&result).contains("<goal_blocked"), "{}", texts(&result));

    ava_harness::transcript::goal_service::resume_goal(&store, None).unwrap();
    assert_eq!(
        ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap().phase,
        GoalPhase::Active
    );
}

#[tokio::test]
#[serial]
async fn update_pause_marks_goal_paused() {
    let (store, _) = tmp_store("pause");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let out = run(&tool, json!({ "action": "pause" })).await.unwrap();
    assert_eq!(out["phase"], "Paused");
    assert_eq!(
        ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap().phase,
        GoalPhase::Paused
    );
}

#[tokio::test]
#[serial]
async fn update_resume_from_blocked_in_human_turn() {
    // 人类在场时可将阻塞目标恢复为 active（blocked 非用户主权态）。
    let (store, _) = tmp_store("resume_blocked");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    ava_harness::transcript::goal_service::block_goal(
        &store,
        GoalBlockCode::model_reported(),
        "external outage",
        None,
    )
    .unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let out = run(&tool, json!({ "action": "resume" })).await.unwrap();
    assert_eq!(out["phase"], "Active");
    assert_eq!(out["goal"]["blocked_reason"], Value::Null);
}

#[tokio::test]
#[serial]
async fn update_resume_denied_when_paused_persisted() {
    // 用户 pause 落盘后再开新回合：模型不得自解（用户主权）。
    let (store, _) = tmp_store("resume_paused");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    ava_harness::transcript::goal_service::pause_goal(&store, None).unwrap();
    let tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let error = run(&tool, json!({ "action": "resume" })).await.unwrap_err();
    assert!(error.contains("GOAL_TOOL_RESUME_PAUSED"), "{error}");
    assert_eq!(
        ava_harness::transcript::goal_service::goal_view(&store).unwrap().unwrap().phase,
        GoalPhase::Paused
    );
}

#[tokio::test]
#[serial]
async fn update_edit_rewrites_objective_only_for_human() {
    let (store, _) = tmp_store("edit");
    ava_harness::transcript::goal_service::create_goal(&store, "old objective", 4, None).unwrap();
    // goal 轮内编辑被拒（无人值守不得改需求）。
    let round_tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::GoalRound));
    let error = run(&round_tool, json!({ "action": "edit", "objective": "new" }))
        .await
        .unwrap_err();
    assert!(error.contains("GOAL_TOOL_REQUIRES_HUMAN"), "{error}");
    // 人类回合可编辑（相位与轮次保留）。
    let human_tool = UpdateGoalTool::new(store.clone(), probe(TurnSource::DirectHuman));
    let out = run(&human_tool, json!({ "action": "edit", "objective": " new objective " }))
        .await
        .unwrap();
    assert_eq!(out["goal"]["objective"], "new objective");
    assert_eq!(out["goal"]["phase"], "Active");
}

#[tokio::test]
#[serial]
async fn update_no_goal_returns_structured_result() {
    // 无目标可更新时保持旧工具语义：ok:false 结构化结果而非失败。
    let (store, _) = tmp_store("no_goal");
    let tool = UpdateGoalTool::new(store, probe(TurnSource::DirectHuman));
    let out = run(&tool, json!({ "action": "complete" })).await.unwrap();
    assert_eq!(out["ok"], false);
    assert_eq!(out["error"], "no active goal to update");
}

#[tokio::test]
#[serial]
async fn update_unknown_action_errors() {
    let (store, _) = tmp_store("unknown");
    ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap();
    let tool = UpdateGoalTool::new(store, probe(TurnSource::DirectHuman));
    assert!(run(&tool, json!({ "action": "clear" })).await.is_err());
    assert!(run(&tool, json!({})).await.is_err());
}

#[tokio::test]
#[serial]
async fn update_blocked_requires_non_empty_reason() {
    let (store, transcript) = tmp_store("blocked_reason");
    let goal = match ava_harness::transcript::goal_service::create_goal(&store, "g", 4, None).unwrap() {
        ava_harness::transcript::goal_service::GoalCommandOutcome::Updated(goal) => goal,
        other => panic!("unexpected outcome: {other:?}"),
    };
    for round in 1..=3 {
        append_goal_round(&transcript, round as usize, &goal.id.to_string(), round);
    }
    let tool = UpdateGoalTool::new(store, probe(TurnSource::GoalRound));
    assert!(run(&tool, json!({ "action": "blocked" })).await.is_err());
    assert!(run(&tool, json!({ "action": "blocked", "reason": "  " }))
        .await
        .is_err());
}
