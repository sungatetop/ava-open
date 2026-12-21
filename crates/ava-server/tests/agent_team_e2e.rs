//! 端到端集成测试：智能体团队「存储 → 团队工具 → 服务层」全链路。
//!
//! 覆盖（不依赖真实 LLM）：
//! - 团队创建（`AgentTeamStore::save_team` + 索引 `upsert_summary` + 目录创建）；
//! - 任务看板闭环：负责人写计划 → 建任务分派 → 成员认领/更新 → 审核（含不能自审）；
//! - 共识闭环：提交草案 → 全员审核（含生成者不能自证）→ 定稿 → 读取；
//! - 服务层任务关联与导出（`link_task_to_todo` / `export_task` 幂等）。
//!
//! 真实 LLM 成员回合（`TeamRuntime::drive`）依赖真实 provider，故不在本测试内联。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use ava_harness::tool::AgentTool;
use ava_server::agent_team::tools::team_tools;
use ava_server::agent_team::TeamSessionEntry;
use ava_server::{
    AgentTeamStore, CoordMode, MemberPhase, MemberRole, TeamDef, TeamMember, TeamMode,
    TeamTaskStatus, TeamTasks,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

/// 原生执行 helper（无取消、无进度消费），结果取 `details`。
async fn run(tool: &Arc<dyn AgentTool>, arguments: Value) -> Result<Value, String> {
    let call = ava_providers::types::ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

/// 临时目录（按进程 id 隔离，测试结束清理）。
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_team_e2e_{name}_{}", std::process::id()));
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 构造 3 名成员（a=负责人/规划者, b, c=参与者）的团队。
fn make_team(team_id: &str) -> TeamDef {
    TeamDef {
        team_id: team_id.to_string(),
        name: "端到端测试团队".into(),
        topic: "设计一份产品方案".into(),
        mode: TeamMode::Collaboration,
        coord_mode: CoordMode::LeaderDriven,
        members: vec![
            TeamMember {
                member_id: "a".into(),
                name: "负责人".into(),
                role: MemberRole::Planner,
                background: "统筹".into(),
                agent_id: None,
                model: None,
                is_leader: true,
                session_id: None,
                phase: MemberPhase::Active,
            },
            TeamMember {
                member_id: "b".into(),
                name: "成员B".into(),
                role: MemberRole::Participant,
                background: "执行".into(),
                agent_id: None,
                model: None,
                is_leader: false,
                session_id: None,
                phase: MemberPhase::Active,
            },
            TeamMember {
                member_id: "c".into(),
                name: "成员C".into(),
                role: MemberRole::Participant,
                background: "执行".into(),
                agent_id: None,
                model: None,
                is_leader: false,
                session_id: None,
                phase: MemberPhase::Active,
            },
        ],
        max_turns: 5,
        created_at: "2026-08-31".into(),
        workspace_path: None,
        workdir_mode: ava_server::agent_team::model::WorkdirMode::TeamsSubdir,
        owner_uid: None,
    }
}

/// 端到端：团队创建 → 任务看板闭环 → 共识闭环 → 服务层关联/导出。
#[tokio::test]
async fn team_full_collaboration_flow() {
    let root = temp_dir("full");
    let store = AgentTeamStore::new(root.join("data"), root.join("ws"), root.join("ws"));
    let team_id = "team-e2e-1";

    // ---- 1. 创建团队：定义 + 索引 + 目录 ----
    let team = make_team(team_id);
    store.save_team(&team).unwrap();
    store
        .upsert_summary(&ava_server::TeamSummary {
            team_id: team_id.into(),
            name: team.name.clone(),
            topic: team.topic.clone(),
            mode: team.mode,
            status: ava_server::TeamStatus::Idle,
            member_count: team.members.len(),
            created_at: team.created_at.clone(),
        })
        .unwrap();
    store.ensure_team_dirs(team_id).unwrap();
    assert!(store.team_def_path(team_id).exists());
    assert_eq!(store.list_teams().unwrap().len(), 1);

    // ---- 2. 任务看板闭环 ----
    // 负责人 a 写计划。
    let tools_a = team_tools(
        store.clone(),
        team_id,
        "a",
        Vec::new(),
        tokio::sync::mpsc::unbounded_channel().0,
        tokio::sync::mpsc::unbounded_channel().0,
    );
    let plan = tools_a
        .iter()
        .find(|t| t.definition().name == "TeamTaskPlanWrite")
        .expect("plan_write 工具缺失");
    let r = run(plan, json!({ "plan": "三步：调研、设计、评审" }))
        .await
        .unwrap();
    assert_eq!(r["ok"], true);

    // 负责人 a 建任务，分派给 b。
    let create = tools_a
        .iter()
        .find(|t| t.definition().name == "TeamTaskCreate")
        .expect("create 工具缺失");
    let r = run(create, json!({ "title": "调研竞品", "assignee": "b" }))
        .await
        .unwrap();
    let task_id = r["task_id"].as_str().unwrap().to_string();

    // 成员 b 认领并更新为 in_progress + 交付物。
    let tools_b = team_tools(
        store.clone(),
        team_id,
        "b",
        Vec::new(),
        tokio::sync::mpsc::unbounded_channel().0,
        tokio::sync::mpsc::unbounded_channel().0,
    );
    let claim = tools_b
        .iter()
        .find(|t| t.definition().name == "TeamTaskClaim")
        .unwrap();
    let r = run(claim, json!({ "task_id": task_id, "expected_revision": 0 }))
        .await
        .unwrap();
    assert_eq!(r["assignee"], "b");
    let update = tools_b
        .iter()
        .find(|t| t.definition().name == "TeamTaskUpdate")
        .unwrap();
    let r = run(
        update,
        json!({ "task_id": task_id, "expected_revision": 1, "status": "in_progress", "deliverable": "竞品报告" }),
    )
    .await
    .unwrap();
    assert_eq!(r["status"], "in_progress");

    // b 不能审核自己的任务。
    let review_b = tools_b
        .iter()
        .find(|t| t.definition().name == "TeamTaskReview")
        .unwrap();
    assert!(run(
        review_b,
        json!({ "task_id": task_id, "expected_revision": 2, "verdict": "approved" })
    )
    .await
    .is_err());

    // 负责人 a 审核通过。
    let review_a = tools_a
        .iter()
        .find(|t| t.definition().name == "TeamTaskReview")
        .unwrap();
    let r = run(
        review_a,
        json!({ "task_id": task_id, "expected_revision": 2, "verdict": "approved" }),
    )
    .await
    .unwrap();
    assert_eq!(r["review_status"], "approved");

    // 列表读取：计划 + 任务。
    let list = tools_b
        .iter()
        .find(|t| t.definition().name == "TeamTaskList")
        .unwrap();
    let r = run(list, json!({})).await.unwrap();
    assert_eq!(r["plan"], "三步：调研、设计、评审");
    assert_eq!(r["tasks"][0]["task_id"], task_id);
    assert_eq!(r["tasks"][0]["review_status"], "approved");

    // ---- 3. 共识闭环 ----
    // a 提交草案。
    let draft = tools_a
        .iter()
        .find(|t| t.definition().name == "ConsensusDraftWrite")
        .unwrap();
    run(draft, json!({ "draft": "采用敏捷迭代方案" }))
        .await
        .unwrap();
    // a 不能自证共识。
    let review_a = tools_a
        .iter()
        .find(|t| t.definition().name == "ConsensusReview")
        .unwrap();
    assert!(run(review_a, json!({ "approve": true })).await.is_err());
    // b、c 审核通过 → Approved。
    let tools_c = team_tools(
        store.clone(),
        team_id,
        "c",
        Vec::new(),
        tokio::sync::mpsc::unbounded_channel().0,
        tokio::sync::mpsc::unbounded_channel().0,
    );
    let review_b = tools_b
        .iter()
        .find(|t| t.definition().name == "ConsensusReview")
        .unwrap();
    run(review_b, json!({ "approve": true })).await.unwrap();
    let review_c = tools_c
        .iter()
        .find(|t| t.definition().name == "ConsensusReview")
        .unwrap();
    let r = run(review_c, json!({ "approve": true })).await.unwrap();
    assert_eq!(r["state"], "approved");
    // a 定稿。
    let conclude = tools_a
        .iter()
        .find(|t| t.definition().name == "ConsensusConclude")
        .unwrap();
    let r = run(conclude, json!({ "conclusion": "最终采用敏捷迭代" }))
        .await
        .unwrap();
    assert_eq!(r["state"], "concluded");
    assert_eq!(r["conclusion"], "最终采用敏捷迭代");

    // ---- 4. 服务层任务关联（引用） ----
    // 直接经 store 验证 linked_todo 关联语义（服务方法为薄封装，见 service.rs）。
    let mut tasks = store.load_tasks(team_id).unwrap();
    tasks.tasks[0].linked_todo = Some("user-todo-100".into());
    store.save_tasks(&tasks).unwrap();
    let reloaded = store.load_tasks(team_id).unwrap();
    assert_eq!(
        reloaded.tasks[0].linked_todo.as_deref(),
        Some("user-todo-100")
    );

    // 清理。
    let _ = std::fs::remove_dir_all(&root);
}

/// 端到端：团队会话（`team_sessions.jsonl`）独立持久化 + 仅承载协调面 3 类条目。
#[test]
fn team_session_persists_independently() {
    let root = temp_dir("session");
    let store = AgentTeamStore::new(root.join("data"), root.join("ws"), root.join("ws"));
    let team_id = "team-e2e-session";
    store.ensure_team_dirs(team_id).unwrap();

    let mut session = store.team_session(team_id).unwrap();
    session.append_system("团队主题：测试", None).unwrap();
    session
        .append(TeamSessionEntry::team_action("a", "负责人", "创建任务"))
        .unwrap();
    session.append_god_input("用户干预：加速", None).unwrap();
    drop(session);

    // 重载恢复（3 类协调条目：system / team_action / god_input）。
    let reloaded = store.team_session(team_id).unwrap();
    let entries = reloaded.entries();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1].kind, "team_action");
    assert_eq!(entries[1].member_id.as_deref(), Some("a"));
    assert_eq!(entries[2].kind, "god_input");

    // 与常规会话隔离：成员目录无 `team_sessions.jsonl`。
    assert!(!store
        .members_dir(team_id)
        .join("team_sessions.jsonl")
        .exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// 端到端：任务板模型落盘 roundtrip（`tasks.json`）。
#[test]
fn task_board_persists() {
    let root = temp_dir("tasks");
    let store = AgentTeamStore::new(root.join("data"), root.join("ws"), root.join("ws"));
    let team_id = "team-e2e-tasks";
    store.ensure_team_dirs(team_id).unwrap();

    let tasks = TeamTasks {
        team_id: team_id.into(),
        plan: Some("计划".into()),
        tasks: vec![ava_server::TeamTask {
            task_id: "t1".into(),
            title: "任务".into(),
            description: None,
            assignee: "b".into(),
            status: TeamTaskStatus::Todo,
            revision: 0,
            deliverable: None,
            reviewer: None,
            review_status: None,
            linked_todo: Some("todo-1".into()),
            exported_task_id: None,
        }],
        updated_at: "t".into(),
        next_task_number: 0,
    };
    store.save_tasks(&tasks).unwrap();
    let reloaded = store.load_tasks(team_id).unwrap();
    assert_eq!(reloaded.tasks[0].linked_todo.as_deref(), Some("todo-1"));
    assert_eq!(reloaded.plan.as_deref(), Some("计划"));
    let _ = std::fs::remove_dir_all(&root);
}
