//! `tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::agent_team::model::{
    CoordMode, MemberPhase, MemberRole, TeamDef, TeamMember, TeamMode, WorkdirMode,
};
use serial_test::serial;

/// 临时目录（按进程 id 隔离，测试结束清理）。
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_agent_team_tools_{name}_{}",
        std::process::id()
    ));
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 构造一个含 3 名成员（a=leader/planner, b, c）的团队存储。
fn store_with_team(name: &str) -> (AgentTeamStore, String) {
    let root = temp_dir(name);
    let store = AgentTeamStore::new(root.join("data"), root.join("ws"), root.join("ws"));
    let team_id = "team-1".to_string();
    let team = TeamDef {
        team_id: team_id.clone(),
        name: "测试团队".into(),
        topic: "t".into(),
        mode: TeamMode::Collaboration,
        coord_mode: CoordMode::LeaderDriven,
        members: vec![
            TeamMember {
                member_id: "a".into(),
                name: "负责人".into(),
                role: MemberRole::Planner,
                background: "".into(),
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
                background: "".into(),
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
                background: "".into(),
                agent_id: None,
                model: None,
                is_leader: false,
                session_id: None,
                phase: MemberPhase::Active,
            },
        ],
        max_turns: 5,
        created_at: "t".into(),
        workspace_path: None,
        workdir_mode: WorkdirMode::TeamsSubdir,
        owner_uid: None,
    };
    store.save_team(&team).unwrap();
    (store, team_id)
}

/// 原生执行 helper（无取消、无进度消费），结果取 `details`。
async fn run(tool: &dyn AgentTool, arguments: Value) -> Result<Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

#[tokio::test]
#[serial]
async fn task_board_full_flow() {
    let (store, team_id) = store_with_team("tasks");
    // 负责人 a 写计划。
    let plan = TeamTaskPlanWrite::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(&plan, json!({ "plan": "分三步完成" })).await.unwrap();
    assert_eq!(r["ok"], true);
    // 负责人 a 建任务，分派给 b（新 id 为单调序号，初始 revision 0）。
    let create = TeamTaskCreate::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(&create, json!({ "title": "任务1", "assignee": "b" }))
        .await
        .unwrap();
    assert_eq!(r["task_id"], "task-1");
    assert_eq!(r["revision"], 0);
    let task_id = r["task_id"].as_str().unwrap().to_string();
    // b 认领（须携带 expected_revision；已分派给自己，允许）。
    let claim = TeamTaskClaim::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    let r = run(
        &claim,
        json!({ "task_id": task_id, "expected_revision": 0 }),
    )
    .await
    .unwrap();
    assert_eq!(r["assignee"], "b");
    assert_eq!(r["revision"], 1);
    // b 更新为 in_progress + 交付物。
    let update = TeamTaskUpdate::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    let r = run(
        &update,
        json!({ "task_id": task_id, "expected_revision": 1, "status": "in_progress", "deliverable": "成果" }),
    )
    .await
    .unwrap();
    assert_eq!(r["status"], "in_progress");
    // b 不能审核自己的任务。
    let review = TeamTaskReview::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    assert!(run(
        &review,
        json!({ "task_id": task_id, "expected_revision": 2, "verdict": "approved" })
    )
    .await
    .is_err());
    // 负责人 a 审核通过。
    let review = TeamTaskReview::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(
        &review,
        json!({ "task_id": task_id, "expected_revision": 2, "verdict": "approved" }),
    )
    .await
    .unwrap();
    assert_eq!(r["review_status"], "approved");
    // 列表读取（revision 随每次变更递增：create 0 → claim 1 → update 2 → review 3）。
    let list = TeamTaskList::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    let r = run(&list, json!({})).await.unwrap();
    assert_eq!(r["plan"], "分三步完成");
    assert_eq!(r["tasks"][0]["task_id"], task_id);
    assert_eq!(r["tasks"][0]["revision"], 3);
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn task_cas_rejects_stale_revision_and_recovers() {
    let (store, team_id) = store_with_team("cas");
    let create = TeamTaskCreate::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(&create, json!({ "title": "任务1" })).await.unwrap();
    let task_id = r["task_id"].as_str().unwrap().to_string();
    // 认领后任务 revision 已 +1，过期视图（revision 0）的更新被 CAS 拒绝。
    let claim = TeamTaskClaim::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    run(
        &claim,
        json!({ "task_id": task_id, "expected_revision": 0 }),
    )
    .await
    .unwrap();
    let update = TeamTaskUpdate::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let err = run(
        &update,
        json!({ "task_id": task_id, "expected_revision": 0, "status": "done" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("已被他人更新"));
    assert!(err.contains("revision 1"));
    assert!(err.contains("TeamTaskList"));
    // 被拒绝的调用不落盘：任务仍停留在 revision 1。
    let list = TeamTaskList::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(&list, json!({})).await.unwrap();
    assert_eq!(r["tasks"][0]["revision"], 1);
    // 重读看板后携带最新 revision 重试成功（模型可自恢复）。
    let latest = r["tasks"][0]["revision"].as_u64().unwrap();
    let r = run(
        &update,
        json!({ "task_id": task_id, "expected_revision": latest, "status": "done" }),
    )
    .await
    .unwrap();
    assert_eq!(r["status"], "done");
    assert_eq!(r["revision"], 2);
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn task_ids_are_monotonic_sequence() {
    let (store, team_id) = store_with_team("ids");
    let create = TeamTaskCreate::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let mut ids = Vec::new();
    for _ in 0..3 {
        let r = run(&create, json!({ "title": "t" })).await.unwrap();
        ids.push(r["task_id"].as_str().unwrap().to_string());
    }
    assert_eq!(ids, vec!["task-1", "task-2", "task-3"]);
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn task_create_rejects_assignee_outside_roster() {
    let (store, team_id) = store_with_team("roster");
    // 携带花名册的基座（生产装配形态）。
    let roster = vec![
        ("a".to_string(), "负责人（planner）".to_string()),
        ("b".to_string(), "成员B（participant）".to_string()),
    ];
    let create = TeamTaskCreate::new(TeamToolBase::scoped(
        store.clone(),
        &team_id,
        "a",
        roster,
        None,
        None,
    ));
    // 花名册内成员可分派。
    let r = run(&create, json!({ "title": "任务1", "assignee": "b" }))
        .await
        .unwrap();
    assert_eq!(r["ok"], true);
    // 花名册外 id 拒绝（协作只发生在团队内）。
    let r = run(
        &create,
        json!({ "title": "任务2", "assignee": "gen-outsider" }),
    )
    .await
    .unwrap_err();
    assert!(r.contains("不在团队名单中"));
    assert!(r.contains("成员B"));
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn team_actions_flow_into_channel() {
    let (store, team_id) = store_with_team("actions");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let base = TeamToolBase::scoped(
        store.clone(),
        &team_id,
        "a",
        vec![
            ("a".into(), "负责人（planner）".into()),
            ("b".into(), "成员B（participant）".into()),
        ],
        Some(tx),
        None,
    );
    let create = TeamTaskCreate::new(base);
    run(&create, json!({ "title": "任务1", "assignee": "b" }))
        .await
        .unwrap();
    let (member_id, action) = rx.recv().await.unwrap();
    assert_eq!(member_id, "a");
    assert!(action.contains("创建任务"));
    assert!(action.contains("成员B") || action.contains("b"));
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn consensus_tools_flow() {
    let (store, team_id) = store_with_team("consensus");
    // a 提交草案。
    let draft = ConsensusDraftWrite::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(&draft, json!({ "draft": "方案A" })).await.unwrap();
    assert_eq!(r["ok"], true);
    // a 不能自证共识。
    let review = ConsensusReview::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    assert!(run(&review, json!({ "approve": true })).await.is_err());
    // b、c 审核通过 → Approved。
    let review = ConsensusReview::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    run(&review, json!({ "approve": true })).await.unwrap();
    let review = ConsensusReview::new(TeamToolBase::new(store.clone(), &team_id, "c"));
    let r = run(&review, json!({ "approve": true })).await.unwrap();
    assert_eq!(r["state"], "approved");
    // 定稿。
    let conclude = ConsensusConclude::new(TeamToolBase::new(store.clone(), &team_id, "a"));
    let r = run(&conclude, json!({ "conclusion": "最终结论" }))
        .await
        .unwrap();
    assert_eq!(r["state"], "concluded");
    assert_eq!(r["conclusion"], "最终结论");
    // 读取。
    let read = ConsensusRead::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    let r = run(&read, json!({})).await.unwrap();
    assert_eq!(r["conclusion"], "最终结论");
    let _ = std::fs::remove_dir_all(root_of(&store));
}

/// 清理辅助：从团队目录向上回溯到临时根。
fn root_of(store: &AgentTeamStore) -> std::path::PathBuf {
    // 团队目录 `<root>/data/projects/<proj>/teams/<teamId>`，向上 4 层到 root。
    let team_dir = store.team_dir("team-1");
    team_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| team_dir)
}

#[tokio::test]
#[serial]
async fn send_message_delivers_to_channel() {
    let (store, team_id) = store_with_team("send_ok");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let base = TeamToolBase::scoped(
        store.clone(),
        &team_id,
        "a",
        vec![("a".into(), "负责人".into()), ("b".into(), "成员B".into())],
        None,
        Some(tx),
    );
    let tool = TeamSendMessage::new(base);
    // 花名册注入工具描述（模型据此选择有意义的目标）。
    assert!(tool
        .definition()
        .description
        .unwrap_or_default()
        .contains("成员B"));
    let r = run(
        &tool,
        json!({ "target_member_id": "b", "content": "请把指标数据发我" }),
    )
    .await
    .unwrap();
    assert_eq!(r["ok"], true);
    assert_eq!(r["delivered"], true);
    assert_eq!(r["target"], "b");
    // 载荷经通道交调度器（身份注入 sender，模型不能伪造）。
    let msg = rx.recv().await.unwrap();
    assert_eq!(msg.sender_id, "a");
    assert_eq!(msg.target_id.as_deref(), Some("b"));
    assert_eq!(msg.content, "请把指标数据发我");
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn send_message_without_target_posts_public_message() {
    let (store, team_id) = store_with_team("send_public");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let base = TeamToolBase::scoped(
        store.clone(),
        &team_id,
        "a",
        vec![("a".into(), "负责人".into()), ("b".into(), "成员B".into())],
        None,
        Some(tx),
    );
    let tool = TeamSendMessage::new(base);
    // 省略 target → 公共消息（全员可见全文）。
    let r = run(&tool, json!({ "content": "结论：本期不启用 L3" }))
        .await
        .unwrap();
    assert_eq!(r["ok"], true);
    assert_eq!(r["delivered"], true);
    assert_eq!(r["scope"], "public");
    let msg = rx.recv().await.unwrap();
    assert_eq!(msg.sender_id, "a");
    assert_eq!(msg.target_id, None);
    assert_eq!(msg.content, "结论：本期不启用 L3");
    // 空字符串 target 视同省略（模型常传空串表达「无目标」）。
    let r = run(
        &tool,
        json!({ "target_member_id": "", "content": "再发一次" }),
    )
    .await
    .unwrap();
    assert_eq!(r["scope"], "public");
    let msg = rx.recv().await.unwrap();
    assert_eq!(msg.target_id, None);
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn message_read_filters_by_member_and_visibility() {
    let (store, team_id) = store_with_team("msg_read");
    // 落三条消息：a 的公共、a→b 定向、b 的公共。
    let mut session = store.team_session(&team_id).unwrap();
    session
        .append(
            crate::agent_team::team_session::TeamSessionEntry::member_message(
                "a",
                "负责人",
                None,
                None,
                "公共一",
            ),
        )
        .unwrap();
    session
        .append(
            crate::agent_team::team_session::TeamSessionEntry::member_message(
                "a",
                "负责人",
                Some("b"),
                Some("成员B"),
                "定向给B",
            ),
        )
        .unwrap();
    session
        .append(
            crate::agent_team::team_session::TeamSessionEntry::member_message(
                "b",
                "成员B",
                None,
                None,
                "公共二",
            ),
        )
        .unwrap();

    // c 视角：看不到 a→b 的定向消息，只看到两条公共。
    let read_c = TeamMessageRead::new(TeamToolBase::new(store.clone(), &team_id, "c"));
    let r = run(&read_c, json!({})).await.unwrap();
    assert_eq!(r["total_matched"], 2);
    assert_eq!(r["messages"][0]["content"], "公共一");
    assert_eq!(r["messages"][1]["content"], "公共二");

    // b 视角：定向消息可见（自己是 target），共三条。
    let read_b = TeamMessageRead::new(TeamToolBase::new(store.clone(), &team_id, "b"));
    let r = run(&read_b, json!({})).await.unwrap();
    assert_eq!(r["total_matched"], 3);

    // member_id 过滤：只看 a 发的（b 视角下 a 的公共 + 定向）。
    let r = run(&read_b, json!({ "member_id": "a" })).await.unwrap();
    assert_eq!(r["total_matched"], 2);
    assert_eq!(r["messages"][0]["sender_id"], "a");

    // limit：取最近 1 条。
    let r = run(&read_b, json!({ "limit": 1 })).await.unwrap();
    assert_eq!(r["returned"], 1);
    assert_eq!(r["truncated"], true);
    assert_eq!(r["messages"][0]["content"], "公共二");
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn message_read_filters_by_explicit_turn() {
    use crate::agent_team::team_session::TeamSessionEntry;
    let (store, team_id) = store_with_team("msg_read_turn");
    let mut session = store.team_session(&team_id).unwrap();
    // 首轮前的条目（轮次未知）与 1/2/3 轮各一条公共消息。
    session
        .append(TeamSessionEntry::member_message(
            "a",
            "负责人",
            None,
            None,
            "轮次前",
        ))
        .unwrap();
    for (turn, text) in [(1usize, "第一轮"), (2, "第二轮"), (3, "第三轮")] {
        session
            .append(
                TeamSessionEntry::member_message("a", "负责人", None, None, text)
                    .with_turn(Some(turn)),
            )
            .unwrap();
    }

    let reader = TeamMessageRead::new(TeamToolBase::new(store.clone(), &team_id, "c"));
    // 不过滤：四条全中（含轮次未知的旧条目）。
    let r = run(&reader, json!({})).await.unwrap();
    assert_eq!(r["total_matched"], 4);

    // since_turn=2：只剩第 2、3 轮（轮次未知条目被排除）。
    let r = run(&reader, json!({ "since_turn": 2 })).await.unwrap();
    assert_eq!(r["total_matched"], 2);
    assert_eq!(r["messages"][0]["content"], "第二轮");
    assert_eq!(r["messages"][0]["turn"], 2);
    assert_eq!(r["messages"][1]["content"], "第三轮");
    let _ = std::fs::remove_dir_all(root_of(&store));
}

#[tokio::test]
#[serial]
async fn send_message_rejects_self_unknown_empty_overlong() {
    let (store, team_id) = store_with_team("send_bad");
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let base = TeamToolBase::scoped(
        store.clone(),
        &team_id,
        "a",
        vec![("a".into(), "负责人".into()), ("b".into(), "成员B".into())],
        None,
        Some(tx),
    );
    let tool = TeamSendMessage::new(base);
    // 禁自消息。
    let e = run(&tool, json!({ "target_member_id": "a", "content": "hi" }))
        .await
        .unwrap_err();
    assert!(e.contains("不能给自己"));
    // 目标须在花名册内（对齐 TeamTaskCreate 的 assignee 校验）。
    let e = run(&tool, json!({ "target_member_id": "zzz", "content": "hi" }))
        .await
        .unwrap_err();
    assert!(e.contains("不在团队花名册"));
    // 空正文。
    let e = run(&tool, json!({ "target_member_id": "b", "content": "  " }))
        .await
        .unwrap_err();
    assert!(e.contains("不能为空"));
    // 限长（16KB + 1 字节）。
    let long = "x".repeat(16 * 1024 + 1);
    let e = run(&tool, json!({ "target_member_id": "b", "content": long }))
        .await
        .unwrap_err();
    assert!(e.contains("超长"));
    let _ = std::fs::remove_dir_all(root_of(&store));
}
