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
