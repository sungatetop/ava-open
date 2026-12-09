//! `store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::agent_team::model::{
    CoordMode, MemberPhase, MemberRole, TeamDef, TeamMember, TeamMode, TeamStatus, TeamTask,
    TeamTaskStatus,
};
use serial_test::serial;

/// 临时目录（按进程 id 隔离，测试结束清理）。
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_agent_team_{name}_{}", std::process::id()));
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_team(team_id: &str) -> TeamDef {
    TeamDef {
        team_id: team_id.to_string(),
        name: "测试团队".into(),
        topic: "讨论 ava 架构".into(),
        mode: TeamMode::Brainstorm,
        coord_mode: CoordMode::Flat,
        members: vec![
            TeamMember {
                member_id: "member-01".into(),
                name: "成员A".into(),
                role: MemberRole::Participant,
                background: "背景".into(),
                agent_id: None,
                is_leader: false,
                session_id: None,
                phase: MemberPhase::Active,
            },
            TeamMember {
                member_id: "member-02".into(),
                name: "成员B".into(),
                role: MemberRole::Participant,
                background: "背景".into(),
                agent_id: None,
                is_leader: false,
                session_id: None,
                phase: MemberPhase::Active,
            },
        ],
        max_turns: 5,
        created_at: "2026-08-30".into(),
        workspace_path: None,
    }
}

#[test]
#[serial]
fn team_crud_roundtrip() {
    let root = temp_dir("crud");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));
    let team = sample_team("team-1");
    store.save_team(&team).unwrap();

    let loaded = store.load_team("team-1").unwrap();
    assert_eq!(loaded.team_id, "team-1");
    assert_eq!(loaded.name, "测试团队");
    assert_eq!(loaded.members.len(), 2);
    assert_eq!(loaded.mode, TeamMode::Brainstorm);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn index_upsert_and_remove() {
    let root = temp_dir("index");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));

    let s1 = TeamSummary {
        team_id: "team-1".into(),
        name: "A".into(),
        topic: "t".into(),
        mode: TeamMode::Debate,
        status: TeamStatus::Idle,
        member_count: 2,
        created_at: "d".into(),
    };
    let s2 = TeamSummary {
        team_id: "team-2".into(),
        name: "B".into(),
        topic: "t".into(),
        mode: TeamMode::Meeting,
        status: TeamStatus::Running,
        member_count: 3,
        created_at: "d".into(),
    };
    store.upsert_summary(&s1).unwrap();
    store.upsert_summary(&s2).unwrap();
    // 更新 s1（幂等 upsert，不重复）。
    store.upsert_summary(&s1).unwrap();
    let list = store.list_teams().unwrap();
    assert_eq!(list.len(), 2);

    // 移除 s1。
    store.remove_summary("team-1").unwrap();
    let list = store.list_teams().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].team_id, "team-2");

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn index_list_teams_paged_sorts_desc_and_slices() {
    let root = temp_dir("index-paged");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));

    let summary = |team_id: &str, created_at: &str| TeamSummary {
        team_id: team_id.into(),
        name: team_id.into(),
        topic: "t".into(),
        mode: TeamMode::Meeting,
        status: TeamStatus::Idle,
        member_count: 1,
        created_at: created_at.into(),
    };
    // 乱序插入：验证按 created_at 数值降序（新团队在前）稳定排序。
    for (id, ts) in [("team-1", "1000"), ("team-2", "3000"), ("team-3", "2000")] {
        store.upsert_summary(&summary(id, ts)).unwrap();
    }

    // 全量（limit 缺省）：降序 + total。
    let (all, total) = store.list_teams_paged(0, None, /*search*/ None).unwrap();
    assert_eq!(total, 3);
    assert_eq!(
        all.iter().map(|t| t.team_id.as_str()).collect::<Vec<_>>(),
        vec!["team-2", "team-3", "team-1"]
    );

    // 首页 + 翻页。
    let (page1, total) = store.list_teams_paged(0, Some(2), /*search*/ None).unwrap();
    assert_eq!(total, 3);
    assert_eq!(
        page1.iter().map(|t| t.team_id.as_str()).collect::<Vec<_>>(),
        vec!["team-2", "team-3"]
    );
    let (page2, total) = store.list_teams_paged(2, Some(2), /*search*/ None).unwrap();
    assert_eq!(total, 3);
    assert_eq!(
        page2.iter().map(|t| t.team_id.as_str()).collect::<Vec<_>>(),
        vec!["team-1"]
    );

    // 偏移越界：返回空页，total 不变。
    let (page, total) = store.list_teams_paged(9, Some(2), /*search*/ None).unwrap();
    assert_eq!(total, 3);
    assert!(page.is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn index_list_teams_paged_search_filters_before_pagination() {
    let root = temp_dir("index-paged-search");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));

    let summary = |team_id: &str, name: &str, topic: &str, created_at: &str| TeamSummary {
        team_id: team_id.into(),
        name: name.into(),
        topic: topic.into(),
        mode: TeamMode::Meeting,
        status: TeamStatus::Idle,
        member_count: 1,
        created_at: created_at.into(),
    };
    store
        .upsert_summary(&summary("team-1", "Alpha 团队", "数据分析", "1000"))
        .unwrap();
    store
        .upsert_summary(&summary("team-2", "Beta 小组", "推理实验", "2000"))
        .unwrap();
    store
        .upsert_summary(&summary("team-3", "Gamma", "数据分析平台", "3000"))
        .unwrap();

    // 按 name 大小写不敏感匹配。
    let (teams, total) = store.list_teams_paged(0, Some(2), Some("gamma")).unwrap();
    assert_eq!(total, 1);
    assert_eq!(teams[0].team_id, "team-3");

    // 按 topic 匹配（两个命中：total 为过滤后总数，分页窗口在过滤结果上取）。
    let (teams, total) = store
        .list_teams_paged(0, Some(1), Some("数据分析"))
        .unwrap();
    assert_eq!(total, 2);
    assert_eq!(
        teams.iter().map(|t| t.team_id.as_str()).collect::<Vec<_>>(),
        vec!["team-3"]
    );
    let (teams, total) = store
        .list_teams_paged(1, Some(1), Some("数据分析"))
        .unwrap();
    assert_eq!(total, 2);
    assert_eq!(teams[0].team_id, "team-1");

    // 空白搜索词视同不过滤。
    let (_, total) = store.list_teams_paged(0, None, Some("  ")).unwrap();
    assert_eq!(total, 3);

    // 无命中。
    let (teams, total) = store.list_teams_paged(0, None, Some("不存在")).unwrap();
    assert_eq!(total, 0);
    assert!(teams.is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn index_update_summary_status() {
    let root = temp_dir("index-status");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));

    let _ = store.upsert_summary(&TeamSummary {
        team_id: "team-1".into(),
        name: "A".into(),
        topic: "t".into(),
        mode: TeamMode::Debate,
        status: TeamStatus::Idle,
        member_count: 2,
        created_at: "d".into(),
    });

    // 状态同步：仅改 status，不重复插入。
    store
        .update_summary_status("team-1", TeamStatus::Finished)
        .unwrap();
    store
        .update_summary_status("team-404", TeamStatus::Running)
        .unwrap();
    let list = store.list_teams().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, TeamStatus::Finished);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn team_workspace_shared() {
    let root = temp_dir("wsdirs");
    let ws = root.join("active-ws");
    let store = AgentTeamStore::new(root.join("data"), root.join("ws"), ws.clone());

    let team_id = "team-9";
    store.ensure_team_dirs(team_id).unwrap();
    assert!(store.team_dir(team_id).exists());

    let wdir = store.ensure_team_workspace(team_id).unwrap();
    assert!(wdir.join("logs").exists());
    assert!(wdir.join("artifacts").exists());
    assert!(wdir.join("data").exists());
    // 团队公共工作空间位于激活工作区 .teams/ 下，而非数据目录。
    let ws_root = ws.join(".teams").join(team_id);
    assert_eq!(wdir, ws_root);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn team_metadata_lives_in_data_root() {
    let root = temp_dir("teams-root");
    let store = AgentTeamStore::new(root.join("data"), root.join("ws"), root.join("ws"));
    // 团队元数据全局收敛到 `<data>/teams/`，不再随工作区/项目目录划分。
    assert_eq!(
        store.team_dir("team-1"),
        root.join("data").join("teams").join("team-1")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn mutate_tasks_is_atomic_under_concurrency() {
    let root = temp_dir("mutate-concurrent");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));
    store.ensure_team_dirs("team-1").unwrap();

    // 两线程并发各写 25 条任务：读改写经 write_lock 事务化，不得丢更新。
    let handles: Vec<_> = (0..2)
        .map(|worker| {
            let store = store.clone();
            std::thread::spawn(move || {
                for i in 0..25 {
                    store
                        .mutate_tasks("team-1", |tasks| {
                            tasks.tasks.push(TeamTask {
                                task_id: format!("task-{worker}-{i}"),
                                title: format!("任务{worker}-{i}"),
                                description: None,
                                assignee: "member-01".into(),
                                status: TeamTaskStatus::Todo,
                                revision: 0,
                                deliverable: None,
                                reviewer: None,
                                review_status: None,
                                linked_todo: None,
                                exported_task_id: None,
                            });
                            tasks.updated_at = "t".into();
                            Ok(())
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }

    let tasks = store.load_tasks("team-1").unwrap();
    assert_eq!(tasks.tasks.len(), 50);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn mutate_tasks_is_atomic_across_store_instances() {
    // 锁必须跨 store 实例共享：service 层每次调用都新建 store，若锁随实例创建，
    // 跨层（service vs runtime）并发写同一 tasks.json 仍会丢更新。
    let root = temp_dir("mutate-cross-instance");
    let store_a = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));
    let store_b = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));
    store_a.ensure_team_dirs("team-1").unwrap();

    let handles: Vec<_> = [store_a.clone(), store_b]
        .into_iter()
        .enumerate()
        .map(|(worker, store)| {
            std::thread::spawn(move || {
                for i in 0..25 {
                    store
                        .mutate_tasks("team-1", |tasks| {
                            tasks.tasks.push(TeamTask {
                                task_id: format!("task-{worker}-{i}"),
                                title: format!("任务{worker}-{i}"),
                                description: None,
                                assignee: "member-01".into(),
                                status: TeamTaskStatus::Todo,
                                revision: 0,
                                deliverable: None,
                                reviewer: None,
                                review_status: None,
                                linked_todo: None,
                                exported_task_id: None,
                            });
                            tasks.updated_at = "t".into();
                            Ok(())
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }

    let tasks = store_a.load_tasks("team-1").unwrap();
    assert_eq!(tasks.tasks.len(), 50);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn tasks_without_new_fields_load_with_defaults() {
    let root = temp_dir("tasks-legacy");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));
    store.ensure_team_dirs("team-1").unwrap();
    // 旧格式 tasks.json：无 next_task_number / revision 字段（serde default 兜底）。
    let legacy = r#"{
        "team_id": "team-1",
        "tasks": [
            { "task_id": "task-0190aabbccddeeff", "title": "旧任务", "assignee": "member-01", "status": "todo" }
        ],
        "updated_at": "1"
    }"#;
    fs::write(store.tasks_path("team-1"), legacy).unwrap();

    let tasks = store.load_tasks("team-1").unwrap();
    assert_eq!(tasks.tasks[0].revision, 0);
    assert_eq!(tasks.next_task_number, 0);

    // 首次派号按既有任务推进（1 条旧任务 → task-2），与旧 hex id 不冲突。
    let next_id = store
        .mutate_tasks("team-1", |tasks| Ok(tasks.next_task_id()))
        .unwrap();
    assert_eq!(next_id, "task-2");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn team_members_without_phase_field_default_to_active() {
    use crate::agent_team::model::MemberPhase;
    let root = temp_dir("team-legacy-phase");
    let store = AgentTeamStore::new(root.clone(), root.join("ws"), root.join("ws"));
    store.ensure_team_dirs("team-1").unwrap();
    // 旧格式 team.json：成员无 phase 字段（serde default 兜底为 active），
    // 且残留已移除的 exec_mode 字段（serde 未知字段忽略，保证旧数据可读）。
    let legacy = r#"{
        "team_id": "team-1",
        "name": "旧团队",
        "topic": "主题",
        "mode": "collaboration",
        "coord_mode": "leader_driven",
        "exec_mode": "sequential",
        "members": [
            { "member_id": "a", "name": "负责人", "role": "planner", "background": "", "is_leader": true },
            { "member_id": "b", "name": "成员B", "role": "participant", "background": "" }
        ],
        "max_turns": 3,
        "created_at": "1"
    }"#;
    fs::write(store.team_def_path("team-1"), legacy).unwrap();

    let team = store.load_team("team-1").unwrap();
    assert!(team.members.iter().all(|m| m.phase == MemberPhase::Active));

    // inactive roundtrip：定向启动未参与 → 持久化 → 重载保持。
    let mut team = team;
    team.members[1].phase = MemberPhase::Inactive;
    store.save_team(&team).unwrap();
    let reloaded = store.load_team("team-1").unwrap();
    assert_eq!(reloaded.members[0].phase, MemberPhase::Active);
    assert_eq!(reloaded.members[1].phase, MemberPhase::Inactive);
    let _ = fs::remove_dir_all(&root);
}
