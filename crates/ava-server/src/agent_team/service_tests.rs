//! `service` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::agent_team::model::MemberPhase;
use serial_test::serial;

fn member(name: &str, role: MemberRole) -> TeamMember {
    TeamMember {
        member_id: format!("member-{name}"),
        name: name.to_string(),
        role,
        background: String::new(),
        agent_id: None,
        is_leader: false,
        session_id: None,
        phase: MemberPhase::Active,
    }
}

#[test]
#[serial]
fn brainstorm_requires_two_participants() {
    // 仅一名参与者 -> 不合法。
    let members = vec![member("A", MemberRole::Participant)];
    assert!(AgentTeamService::validate_role_composition(TeamMode::Brainstorm, &members).is_some());

    // 两名参与者 -> 合法。
    let members = vec![
        member("A", MemberRole::Participant),
        member("B", MemberRole::Participant),
    ];
    assert!(AgentTeamService::validate_role_composition(TeamMode::Brainstorm, &members).is_none());
}

#[test]
#[serial]
fn debate_requires_moderator() {
    // 无主持者 -> 不合法。
    let members = vec![
        member("A", MemberRole::Participant),
        member("B", MemberRole::Participant),
    ];
    assert!(AgentTeamService::validate_role_composition(TeamMode::Debate, &members).is_some());

    // 有主持者 + 两名参与者 -> 合法。
    let members = vec![
        member("M", MemberRole::Moderator),
        member("A", MemberRole::Participant),
        member("B", MemberRole::Participant),
    ];
    assert!(AgentTeamService::validate_role_composition(TeamMode::Debate, &members).is_none());
}

#[test]
#[serial]
fn collaboration_requires_planner() {
    // 无规划者 -> 不合法。
    let members = vec![member("A", MemberRole::Participant)];
    assert!(
        AgentTeamService::validate_role_composition(TeamMode::Collaboration, &members).is_some()
    );

    // 有规划者 + 参与者 -> 合法。
    let members = vec![
        member("P", MemberRole::Planner),
        member("A", MemberRole::Participant),
    ];
    assert!(
        AgentTeamService::validate_role_composition(TeamMode::Collaboration, &members).is_none()
    );
}

#[test]
#[serial]
fn observers_do_not_count_as_participants() {
    let members = vec![
        member("O1", MemberRole::Observer),
        member("O2", MemberRole::Observer),
    ];
    // 两名观察者不算参与者 -> 头脑风暴不合法。
    assert!(AgentTeamService::validate_role_composition(TeamMode::Brainstorm, &members).is_some());
}

/// 构造一个含单任务的团队存储（落临时目录）。
fn store_with_task() -> (AgentTeamStore, String, String) {
    use crate::agent_team::model::{TeamTask, TeamTasks};
    let dir = std::env::temp_dir().join(format!(
        "ava_agent_team_service_link_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = AgentTeamStore::new(dir.join("data"), dir.join("ws"), dir.join("ws"));
    let team_id = "team-link".to_string();
    store
        .save_team(&TeamDef {
            team_id: team_id.clone(),
            name: "t".into(),
            topic: "t".into(),
            mode: TeamMode::Collaboration,
            coord_mode: CoordMode::LeaderDriven,
            members: vec![member("A", MemberRole::Planner)],
            max_turns: 3,
            created_at: "t".into(),
            workspace_path: None,
            workdir_mode: crate::agent_team::model::WorkdirMode::TeamsSubdir,
            owner_uid: None,
        })
        .unwrap();
    let task_id = "task-1".to_string();
    store
        .save_tasks(&TeamTasks {
            team_id: team_id.clone(),
            plan: None,
            tasks: vec![TeamTask {
                task_id: task_id.clone(),
                title: "任务".into(),
                description: None,
                assignee: "member-A".into(),
                status: crate::agent_team::model::TeamTaskStatus::Done,
                revision: 0,
                deliverable: Some("成果".into()),
                reviewer: None,
                review_status: None,
                linked_todo: None,
                exported_task_id: None,
            }],
            updated_at: "t".into(),
            next_task_number: 0,
        })
        .unwrap();
    (store, team_id, task_id)
}

#[test]
#[serial]
fn link_task_to_todo_sets_reference() {
    let (store, team_id, _task_id) = store_with_task();
    // 关联用户任务：写入 linked_todo 引用（不复制内容）。
    let mut tasks = store.load_tasks(&team_id).unwrap();
    tasks.tasks[0].linked_todo = Some("todo-9".into());
    store.save_tasks(&tasks).unwrap();
    let reloaded = store.load_tasks(&team_id).unwrap();
    assert_eq!(reloaded.tasks[0].linked_todo.as_deref(), Some("todo-9"));
    // 清理临时目录。
    let binding = store.team_dir(&team_id);
    let dir = binding
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

// —— ADR-007 D1：workspace_root 同工作空间启动互斥（纯函数判定） ——

/// 构造互斥判定用的团队定义（只关心 id / 名称 / 归属工作区 / 工作目录模式）。
fn conflict_team(id: &str, name: &str, ws: &str, mode: WorkdirMode) -> TeamDef {
    TeamDef {
        team_id: id.to_string(),
        name: name.to_string(),
        topic: "t".into(),
        mode: TeamMode::Collaboration,
        coord_mode: CoordMode::Flat,
        members: vec![member("A", MemberRole::Planner)],
        max_turns: 3,
        created_at: "t".into(),
        workspace_path: Some(ws.to_string()),
        workdir_mode: mode,
        owner_uid: None,
    }
}

#[test]
#[serial]
fn workspace_root_conflict_blocks_second_live_team_in_same_workspace() {
    let ws = "C:/ws/project";
    let me = conflict_team("team-b", "新团队", ws, WorkdirMode::WorkspaceRoot);
    let other = conflict_team("team-a", "在跑的团队", ws, WorkdirMode::WorkspaceRoot);
    let err = AgentTeamService::workspace_root_conflict(
        std::path::Path::new(ws),
        &me,
        &[other],
        &["team-a"],
    )
    .unwrap_err();
    // 错误可行动：含对方团队名 + 两条出路。
    assert!(err.contains("在跑的团队"), "错误应含对方团队名: {err}");
    assert!(err.contains("团队子目录"), "错误应给出改模式出路: {err}");
}

#[test]
#[serial]
fn workspace_root_conflict_ignores_stale_state_without_live_runtime() {
    let ws = "C:/ws/project";
    let me = conflict_team("team-b", "新团队", ws, WorkdirMode::WorkspaceRoot);
    let other = conflict_team("team-a", "残留团队", ws, WorkdirMode::WorkspaceRoot);
    // 无存活 runtime（state.json 残留 running 不算）→ 不拦截。
    assert!(
        AgentTeamService::workspace_root_conflict(std::path::Path::new(ws), &me, &[other], &[])
            .is_ok()
    );
}

#[test]
#[serial]
fn workspace_root_conflict_ignores_other_workspace_and_subdir_teams() {
    let ws = "C:/ws/project";
    let me = conflict_team("team-b", "新团队", ws, WorkdirMode::WorkspaceRoot);

    // 不同工作空间的 workspace_root 团队：不拦截。
    let other_ws = conflict_team("team-a", "别的项目", "C:/ws/other", WorkdirMode::WorkspaceRoot);
    assert!(AgentTeamService::workspace_root_conflict(
        std::path::Path::new(ws),
        &me,
        &[other_ws],
        &["team-a"]
    )
    .is_ok());

    // 同工作空间的 teams_subdir 团队：各自隔离，不拦截。
    let subdir = conflict_team("team-c", "子目录团队", ws, WorkdirMode::TeamsSubdir);
    assert!(AgentTeamService::workspace_root_conflict(
        std::path::Path::new(ws),
        &me,
        &[subdir],
        &["team-c"]
    )
    .is_ok());
}

#[test]
#[serial]
fn teams_subdir_team_never_blocked() {
    let ws = "C:/ws/project";
    let me = conflict_team("team-b", "子目录团队", ws, WorkdirMode::TeamsSubdir);
    let other = conflict_team("team-a", "在跑的工作空间根团队", ws, WorkdirMode::WorkspaceRoot);
    // 本团队为 teams_subdir → 无论对方如何都不拦截。
    assert!(AgentTeamService::workspace_root_conflict(
        std::path::Path::new(ws),
        &me,
        &[other],
        &["team-a"]
    )
    .is_ok());
}
