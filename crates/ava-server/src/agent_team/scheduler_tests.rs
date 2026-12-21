//! `scheduler` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::agent_team::board_cache::BoardLine;
use crate::agent_team::model::{
    ConsensusReview, ConsensusState, ReviewStatus, TeamConsensus, TeamMode, TeamTask,
    TeamTaskStatus, TeamTasks, WorkdirMode,
};
use serial_test::serial;

/// 构造测试团队：a=负责人（planner），b/c=参与者。

#[test]
#[serial]
fn member_todo_file_stem_sanitizes_unsafe_chars() {
    assert_eq!(member_todo_file_stem("member-负责人"), "member-负责人");
    assert_eq!(member_todo_file_stem("member-a_01"), "member-a_01");
    // 非法字符与路径分隔符折叠为 `_`，杜绝 `../` 逃逸。
    assert_eq!(member_todo_file_stem("a/b\\c:d"), "a_b_c_d");
    assert_eq!(member_todo_file_stem(".."), "member");
    assert_eq!(member_todo_file_stem(""), "member");
}

fn test_team() -> TeamDef {
    TeamDef {
        team_id: "team-1".into(),
        name: "测试团队".into(),
        topic: "主题".into(),
        mode: TeamMode::Collaboration,
        coord_mode: CoordMode::LeaderDriven,
        members: vec![
            TeamMember {
                member_id: "a".into(),
                name: "负责人".into(),
                role: MemberRole::Planner,
                background: "数据工程".into(),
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
    }
}

fn tasks_with(tasks: Vec<TeamTask>) -> TeamTasks {
    TeamTasks {
        team_id: "team-1".into(),
        plan: None,
        tasks,
        updated_at: "t".into(),
        next_task_number: 0,
    }
}

fn task(title: &str, assignee: &str, status: TeamTaskStatus) -> TeamTask {
    TeamTask {
        task_id: format!("task-{title}"),
        title: title.into(),
        description: None,
        assignee: assignee.into(),
        status,
        revision: 0,
        deliverable: None,
        reviewer: None,
        review_status: None,
        linked_todo: None,
        exported_task_id: None,
    }
}

fn consensus(state: ConsensusState) -> TeamConsensus {
    TeamConsensus {
        team_id: "team-1".into(),
        state,
        draft: None,
        draft_author: None,
        conclusion: None,
        reviews: Vec::new(),
        updated_at: "t".into(),
    }
}

#[test]
#[serial]
fn phase_directive_empty_board_splits_by_role() {
    let team = test_team();
    let d = phase_directive(&team, "a", None, None).unwrap();
    assert!(d.contains("TeamTaskPlanWrite"));
    assert!(d.contains("TeamTaskCreate"));
    // 非负责人先给建议，不分派。
    let d = phase_directive(&team, "b", None, None).unwrap();
    assert!(d.contains("任务建议"));
    assert!(!d.contains("TeamTaskCreate"));
}

#[test]
#[serial]
fn phase_directive_points_member_to_own_tasks_only() {
    let team = test_team();
    let tasks = tasks_with(vec![
        task("调研", "b", TeamTaskStatus::Todo),
        task("写作", "c", TeamTaskStatus::InProgress),
    ]);
    let d = phase_directive(&team, "b", Some(&tasks), None).unwrap();
    assert!(d.contains("「调研」"));
    assert!(!d.contains("「写作」"));
}

#[test]
#[serial]
fn phase_directive_review_takes_priority() {
    let team = test_team();
    let mut t = task("交付", "c", TeamTaskStatus::Done);
    t.reviewer = Some("a".into());
    t.review_status = Some(ReviewStatus::Pending);
    let tasks = tasks_with(vec![t, task("调研", "a", TeamTaskStatus::Todo)]);
    let d = phase_directive(&team, "a", Some(&tasks), None).unwrap();
    assert!(d.contains("等待你审核"));
}

#[test]
#[serial]
fn phase_directive_unassigned_tasks_by_role() {
    let team = test_team();
    let tasks = tasks_with(vec![task("空任务", "", TeamTaskStatus::Todo)]);
    let d = phase_directive(&team, "a", Some(&tasks), None).unwrap();
    assert!(d.contains("指派"));
    let d = phase_directive(&team, "b", Some(&tasks), None).unwrap();
    assert!(d.contains("TeamTaskClaim"));
}

#[test]
#[serial]
fn phase_directive_all_done_prompts_consensus_draft() {
    let team = test_team();
    let tasks = tasks_with(vec![task("调研", "b", TeamTaskStatus::Done)]);
    // 任务全完成时由建板责任人（负责人）提交共识草案，其余成员本轮无事可做。
    let d = phase_directive(&team, "a", Some(&tasks), None).unwrap();
    assert!(d.contains("共识草案"));
    assert!(phase_directive(&team, "b", Some(&tasks), None).is_none());
}

#[test]
#[serial]
fn phase_directive_awaiting_review_routes_by_role() {
    let team = test_team();
    let c = TeamConsensus {
        draft: Some("草案".into()),
        draft_author: Some("a".into()),
        ..consensus(ConsensusState::AwaitingReview)
    };
    // 提出者等待审核（本轮无事可做）。
    assert!(phase_directive(&team, "a", None, Some(&c)).is_none());
    // 未审核成员去投票。
    let d = phase_directive(&team, "b", None, Some(&c)).unwrap();
    assert!(d.contains("ConsensusReview"));
    // 已审核成员等待他人（本轮无事可做）。
    let reviewed = TeamConsensus {
        reviews: vec![ConsensusReview {
            reviewer: "b".into(),
            approve: true,
            comment: None,
            at: "t".into(),
        }],
        ..c
    };
    assert!(phase_directive(&team, "b", None, Some(&reviewed)).is_none());
    // 尚未投票的成员仍就绪。
    assert!(phase_directive(&team, "c", None, Some(&reviewed)).is_some());
}

#[test]
#[serial]
fn phase_directive_approved_prompts_only_author_to_conclude() {
    let team = test_team();
    let mut approved = consensus(ConsensusState::Approved);
    approved.draft_author = Some("a".into());
    let d = phase_directive(&team, "a", None, Some(&approved)).unwrap();
    assert!(d.contains("ConsensusConclude"));
    // 非作者不参与定稿（本轮无事可做）。
    assert!(phase_directive(&team, "b", None, Some(&approved)).is_none());
    // 定稿后全员收敛。
    assert!(phase_directive(
        &team,
        "a",
        None,
        Some(&consensus(ConsensusState::Concluded))
    )
    .is_none());
    assert!(phase_directive(
        &team,
        "b",
        None,
        Some(&consensus(ConsensusState::Concluded))
    )
    .is_none());
}

#[test]
#[serial]
fn phase_directive_failed_routes_to_draft_author() {
    let team = test_team();
    let mut failed = consensus(ConsensusState::Failed);
    failed.draft_author = Some("b".into());
    let d = phase_directive(&team, "b", None, Some(&failed)).unwrap();
    assert!(d.contains("修正"));
    // 非作者本轮无事可做。
    assert!(phase_directive(&team, "c", None, Some(&failed)).is_none());
}

#[test]
#[serial]
fn member_briefing_includes_roster_and_conventions() {
    let team = test_team();
    let b = member_briefing(&team, &team.members[1]);
    assert!(b.contains("成员B"));
    assert!(b.contains("id: b"));
    // 花名册包含其他成员（含背景）。
    assert!(b.contains("负责人"));
    assert!(b.contains("数据工程"));
    // 协作约定：无人值守、禁止委派外部智能体、交付物 Present 宣告纪律。
    assert!(b.contains("无人值守"));
    assert!(b.contains("不要尝试委派团队之外的智能体"));
    assert!(b.contains("用 Present 工具宣告"));
}

#[test]
#[serial]
fn workspace_rules_section_defines_directory_semantics() {
    let r = workspace_rules_section();
    // 目录语义：根目录=终版交付物，data=素材，artifacts=草稿，logs=日志，.todos=系统管理。
    assert!(r.contains("## 团队工作空间文档规则"));
    assert!(r.contains("根目录"));
    assert!(r.contains("data/"));
    assert!(r.contains("artifacts/"));
    assert!(r.contains("logs/"));
    assert!(r.contains(".todos/"));
    // Markdown 头部纪律：frontmatter 四字段 + kebab-case 命名。
    assert!(r.contains("frontmatter"));
    assert!(r.contains("title"));
    assert!(r.contains("author"));
    assert!(r.contains("date"));
    assert!(r.contains("turn"));
    assert!(r.contains("kebab-case"));
}

#[test]
#[serial]
fn member_briefing_includes_workspace_rules() {
    let team = test_team();
    let b = member_briefing(&team, &team.members[1]);
    // 简报拼接工作空间文档规则节；旧的「共享产物写根目录」条目已由该节承载。
    assert!(b.contains("## 团队工作空间文档规则"));
    assert!(b.contains("Present 只宣告根目录的终版文件"));
    assert!(!b.contains("团队共享产物写入团队工作空间根目录"));
}

#[test]
#[serial]
fn status_snapshot_counts_tasks_and_consensus() {
    let (store, team_id) = {
        let root = std::env::temp_dir().join(format!("ava_scheduler_snap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store = AgentTeamStore::new(root.join("data"), root.join("ws"), root.join("ws"));
        let team_id = "team-snap".to_string();
        let mut tasks = tasks_with(vec![
            task("T1", "b", TeamTaskStatus::Todo),
            task("T2", "c", TeamTaskStatus::Done),
        ]);
        tasks.team_id = team_id.clone();
        store.save_tasks(&tasks).unwrap();
        let mut c = consensus(ConsensusState::AwaitingReview);
        c.team_id = team_id.clone();
        store.save_consensus(&c).unwrap();
        (store, team_id)
    };
    let snap = status_snapshot(&store, &team_id);
    assert!(snap.contains("共 2 项"));
    assert!(snap.contains("待办 1"));
    assert!(snap.contains("已完成 1"));
    assert!(snap.contains("草案待审核"));
    // 无数据的团队回退为提示文本。
    let snap = status_snapshot(&store, "team-empty");
    assert!(snap.contains("尚未建立"));
    assert!(snap.contains("尚无草案"));
}

#[test]
#[serial]
fn member_input_from_appends_directive() {
    let team = test_team();
    let tasks = tasks_with(vec![task("调研", "b", TeamTaskStatus::Todo)]);
    let input = member_input_from(&team, "b", "BASE", Some(&tasks), None);
    assert!(input.starts_with("BASE"));
    assert!(input.contains("[调度指令]"));
    assert!(input.contains("「调研」"));
}

#[test]
#[serial]
fn parse_mentions_matches_roster_by_id_and_dedups() {
    let team = test_team();
    // 停止态任务消息典型形态：前缀共存 + 多提及 + 重复提及去重、按出现顺序。
    let text =
        "用户任务消息：@负责人(agent_id=a) 与 @成员B(agent_id=b) 先看，@负责人(agent_id=a) 收尾";
    let m = parse_mentions(text, &team.members);
    assert_eq!(
        m,
        vec![
            ("a".to_string(), "负责人".to_string()),
            ("b".to_string(), "成员B".to_string()),
        ]
    );
}

#[test]
#[serial]
fn parse_mentions_ignores_invalid_tokens() {
    let team = test_team();
    // id 未命中花名册 / 空名称 / 普通 @ 文本 / 空 id 均无效。
    let text = "@路人(agent_id=zz) 看下 @a 与 (agent_id=b) 空名(agent_id=)，邮箱 a@b.com";
    assert!(parse_mentions(text, &team.members).is_empty());
}

#[test]
#[serial]
fn parse_mentions_uses_id_as_validity_criterion() {
    let team = test_team();
    // 有效性以 id 命中花名册为准，名称仅展示（与前端 token 渲染对齐）。
    let m = parse_mentions("@随便什么(agent_id=b)", &team.members);
    assert_eq!(m, vec![("b".to_string(), "成员B".to_string())]);
}

#[test]
#[serial]
fn mention_ids_dedups_and_skips_invalid() {
    // 提取不校验花名册：无效 token（空名/带空格/普通 @）跳过，重复 id 去重。
    let text = "@负责人(agent_id=a) 与 @成员B(agent_id=b)、@负责人(agent_id=a)、@a 与 (agent_id=b) 空名(agent_id=)";
    assert_eq!(mention_ids(text), vec!["a".to_string(), "b".to_string()]);
    assert!(mention_ids("没有任何 mention").is_empty());
}

#[test]
#[serial]
fn participation_line_full_roster_is_none() {
    let team = test_team();
    let active = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let names: std::collections::HashMap<String, String> = team
        .members
        .iter()
        .map(|m| (m.member_id.clone(), m.name.clone()))
        .collect();
    // 全员参与 → None（状态快照保持原形态）。
    assert!(participation_line(&team, &active, &names).is_none());
}

#[test]
#[serial]
fn participation_line_lists_active_and_absent() {
    let team = test_team();
    // 定向启动子集（a、b 参与，c 未参与）：参与按装配顺序，未参与按花名册顺序。
    let active = vec!["b".to_string(), "a".to_string()];
    let names: std::collections::HashMap<String, String> = team
        .members
        .iter()
        .map(|m| (m.member_id.clone(), m.name.clone()))
        .collect();
    let line = participation_line(&team, &active, &names).unwrap();
    assert_eq!(line, "本轮参与成员：成员B、负责人；未参与本轮：成员C");
    // 未知 id（花名册外）显示原 id（防御完备）。
    let line = participation_line(&team, &["zz".to_string()], &names).unwrap();
    assert!(line.contains("未参与本轮：负责人、成员B、成员C"));
    assert!(line.contains("本轮参与成员：zz"));
}

#[test]
#[serial]
fn render_board_member_message_three_viewpoints() {
    // 成员 a → b 的定向消息：target 见全文，sender 见回执，旁人只见信封摘要。
    let board = vec![(
        1u64,
        BoardLine::Message {
            sender_id: "a".into(),
            sender_name: "负责人".into(),
            target_id: Some("b".into()),
            target_name: Some("成员B".into()),
            content: "请把指标数据发我".into(),
        },
    )];
    // target：全文。
    let target_view = render_board("主题", &board, "b", 0);
    assert!(target_view.contains("[定向消息 from 负责人]:"));
    assert!(target_view.contains("请把指标数据发我"));
    // sender：回执（不含正文）。
    let sender_view = render_board("主题", &board, "a", 0);
    assert!(sender_view.contains("你已向 成员B 发送定向消息"));
    assert!(!sender_view.contains("请把指标数据发我"));
    // 旁人：一行信封摘要（不含正文，保持黑板可观测但不广播内容）。
    let other_view = render_board("主题", &board, "c", 0);
    assert!(other_view.contains("负责人 向 成员B 发送了定向消息"));
    assert!(!other_view.contains("请把指标数据发我"));
}

#[test]
#[serial]
fn render_board_public_message_visible_to_all() {
    // 公共消息（target 缺省）：全员（含发送者）都见全文。
    let board = vec![(
        1u64,
        BoardLine::Message {
            sender_id: "a".into(),
            sender_name: "负责人".into(),
            target_id: None,
            target_name: None,
            content: "结论：本期不启用 L3".into(),
        },
    )];
    for viewer in ["a", "b", "c"] {
        let view = render_board("主题", &board, viewer, 0);
        assert!(
            view.contains("[公共消息 from 负责人]:"),
            "viewer {viewer} 应看到公共消息标记：{view}"
        );
        assert!(
            view.contains("结论：本期不启用 L3"),
            "viewer {viewer} 应看到公共消息全文：{view}"
        );
    }
}

#[test]
#[serial]
fn render_board_user_message_marked_as_user() {
    // 用户消息（成员化）：渲染为 [用户消息] 行，与成员公共消息区分。
    let board = vec![(
        1u64,
        BoardLine::Message {
            sender_id: "user".into(),
            sender_name: "用户".into(),
            target_id: None,
            target_name: None,
            content: "请补充成本数据".into(),
        },
    )];
    let view = render_board("主题", &board, "a", 0);
    assert!(view.contains("[用户消息]:\n请补充成本数据"));
}

#[test]
#[serial]
fn render_board_unread_watermark_folds_consumed() {
    // 未读水位（阶段 2）：ts ≤ 水位的条目折叠为摘要，只渲染未读增量。
    let board: Vec<(u64, BoardLine)> = (1..=5u64)
        .map(|i| {
            (
                i,
                BoardLine::Text(format!("[公共消息 from 成员a]:\n消息{i}")),
            )
        })
        .collect();
    // 水位 3：消息 1-3 已读折叠，4-5 未读全文。
    let view = render_board("主题", &board, "b", 3);
    assert!(view.contains("[历史摘要] 更早的 3 条团队消息已读"));
    assert!(view.contains("消息4"));
    assert!(view.contains("消息5"));
    assert!(!view.contains("消息3"));
    // 水位 0：全部未读，无折叠摘要。
    let view = render_board("主题", &board, "b", 0);
    assert!(!view.contains("[历史摘要]"));
    assert!(view.contains("消息1"));
}

#[test]
#[serial]
fn render_board_folds_entries_beyond_window() {
    // 超过单轮窗口的未读条目折叠为一行摘要，并提示用 TeamMessageRead 检索。
    let board: Vec<(u64, BoardLine)> = (1..=50u64)
        .map(|i| (i, BoardLine::Text(format!("[发言人: a]:\n消息{i}"))))
        .collect();
    let view = render_board("主题", &board, "a", 0);
    assert!(view.contains("[历史摘要] 另有 10 条未读消息超出单轮窗口已折叠"));
    assert!(view.contains("TeamMessageRead"));
    // 窗口内（最近 40 条）保留全文，窗口外不出现。
    assert!(view.contains("消息50"));
    assert!(view.contains("消息11"));
    assert!(!view.contains("消息10\n"));
}

#[test]
#[serial]
fn flat_mode_assigns_planner_to_first_planner_or_first_member() {
    // 扁平模式无 is_leader：建板责任落到首个规划者（无则首个成员），
    // 否则无人被要求写计划/建任务，任务板永远为空。
    let mut team = test_team();
    team.coord_mode = CoordMode::Flat;
    for m in &mut team.members {
        m.is_leader = false;
    }
    // a 是 planner → 唯一建板责任人。
    assert!(is_flat_planner(&team, "a"));
    assert!(!is_flat_planner(&team, "b"));
    assert!(!is_flat_planner(&team, "c"));

    // 无 planner 时退化为首个成员。
    let mut no_planner = test_team();
    no_planner.coord_mode = CoordMode::Flat;
    for m in &mut no_planner.members {
        m.is_leader = false;
        m.role = MemberRole::Participant;
    }
    assert!(is_flat_planner(&no_planner, "a"));
    assert!(!is_flat_planner(&no_planner, "b"));
}

#[test]
#[serial]
fn flat_mode_directive_asks_planner_to_build_board() {
    // 扁平模式空看板：建板责任人收到「写计划/建任务」指令，其余成员只给建议。
    let mut team = test_team();
    team.coord_mode = CoordMode::Flat;
    for m in &mut team.members {
        m.is_leader = false;
    }
    let planner_directive = phase_directive(&team, "a", None, None).unwrap();
    assert!(planner_directive.contains("TeamTaskPlanWrite"));
    let other_directive = phase_directive(&team, "b", None, None).unwrap();
    assert!(!other_directive.contains("TeamTaskPlanWrite"));
    assert!(other_directive.contains("建议"));
}

#[test]
#[serial]
fn phase_directive_differs_by_team_mode() {
    // 五种形态必须真正改变指令内容（而非仅换展示名）：同一成员、同一看板状态
    // 下，形态前缀各异且包含各自的工作方式关键词。
    let modes = [
        (TeamMode::Brainstorm, "头脑风暴"),
        (TeamMode::Debate, "结构化辩论"),
        (TeamMode::Socratic, "苏格拉底教学"),
        (TeamMode::Meeting, "模拟会议"),
        (TeamMode::Collaboration, "多智能体协作"),
    ];
    let mut seen = std::collections::HashSet::new();
    for (mode, keyword) in modes {
        let mut team = test_team();
        team.mode = mode;
        let d = phase_directive(&team, "b", None, None).unwrap();
        assert!(
            d.contains(keyword),
            "形态 {mode:?} 的指令缺少形态前缀「{keyword}」：{d}"
        );
        assert!(
            seen.insert(d),
            "形态 {mode:?} 的指令与其他形态完全相同"
        );
    }
}

#[test]
#[serial]
fn phase_directive_appends_consensus_protocol_only_for_consensus_steps() {
    // 共识动作相关指令追加形态达成标准；纯执行阶段不追加。
    let mut team = test_team();
    team.mode = TeamMode::Debate;
    let mut approved = consensus(ConsensusState::Approved);
    approved.draft_author = Some("a".into());
    let d = phase_directive(&team, "a", None, Some(&approved)).unwrap();
    assert!(d.contains("ConsensusConclude"));
    assert!(d.contains("仲裁意见"));

    let tasks = tasks_with(vec![task("调研", "b", TeamTaskStatus::Todo)]);
    let d = phase_directive(&team, "b", Some(&tasks), None).unwrap();
    assert!(!d.contains("共识标准"));
}

#[test]
#[serial]
fn turn_policy_covers_all_modes_with_non_empty_text() {
    for mode in [
        TeamMode::Brainstorm,
        TeamMode::Debate,
        TeamMode::Socratic,
        TeamMode::Meeting,
        TeamMode::Collaboration,
    ] {
        let p = turn_policy(mode);
        assert!(!p.directive_prefix.is_empty());
        assert!(!p.consensus_protocol.is_empty());
        assert!(p.directive_prefix.contains("形态要求"));
    }
}

#[test]
#[serial]
fn ready_members_empty_board_includes_everyone() {
    // 空看板下人人有事可做（负责人建板，其余给建议）→ 就绪集 = 全部活动成员。
    let team = test_team();
    let active = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    assert_eq!(ready_members(&team, &active, None, None, &[]), active);
}

#[test]
#[serial]
fn ready_members_single_reviewer_yields_serial_wave() {
    // 全员等待、只有审核人可推进 → 就绪集长度 1，自然退化为串行。
    let team = test_team();
    let mut t = task("交付", "c", TeamTaskStatus::Done);
    t.reviewer = Some("a".into());
    t.review_status = Some(ReviewStatus::Pending);
    let tasks = tasks_with(vec![t]);
    let active = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let ready = ready_members(&team, &active, Some(&tasks), None, &[]);
    assert_eq!(ready, vec!["a".to_string()]);
    assert_eq!(priority_wave(&team, &ready), ready);
}

#[test]
#[serial]
fn ready_members_all_waiting_is_empty() {
    // 共识待审：作者与已投票者都无事可做，只剩未投票者。
    let team = test_team();
    let c = TeamConsensus {
        draft: Some("草案".into()),
        draft_author: Some("a".into()),
        reviews: vec![ConsensusReview {
            reviewer: "b".into(),
            approve: true,
            comment: None,
            at: "t".into(),
        }],
        ..consensus(ConsensusState::AwaitingReview)
    };
    let active = vec!["a".to_string(), "b".to_string()];
    assert!(ready_members(&team, &active, None, Some(&c), &[]).is_empty());
    // 定稿后全员收敛（无就绪成员 → 事件驱动主循环退出）。
    let concluded = consensus(ConsensusState::Concluded);
    assert!(ready_members(&team, &active, None, Some(&concluded), &[]).is_empty());
}

#[test]
#[serial]
fn ready_members_mention_signal_adds_waiting_member() {
    // 事件就绪信号（阶段 3）：共识待审时作者本无事可做，但被 @ 提及 → 就绪。
    let team = test_team();
    let c = TeamConsensus {
        draft: Some("草案".into()),
        draft_author: Some("a".into()),
        reviews: vec![ConsensusReview {
            reviewer: "b".into(),
            approve: true,
            comment: None,
            at: "t".into(),
        }],
        ..consensus(ConsensusState::AwaitingReview)
    };
    let active = vec!["a".to_string(), "b".to_string()];
    let mentioned = vec!["a".to_string()];
    assert_eq!(
        ready_members(&team, &active, None, Some(&c), &mentioned),
        vec!["a".to_string()],
        "被提及成员应追加进就绪集"
    );
    // 未提及的成员仍不就绪（事件信号不放大就绪集）。
    assert!(ready_members(&team, &active, None, Some(&c), &["zz".to_string()]).is_empty());
}

#[test]
#[serial]
fn priority_wave_leader_first_only_in_leader_driven() {
    let team = test_team();
    let active = vec!["b".to_string(), "a".to_string(), "c".to_string()];
    // 负责人就绪时本轮只推进负责人（规划/分派先于执行）。
    assert_eq!(priority_wave(&team, &active), vec!["a".to_string()]);
    // 负责人不就绪时就绪集即波次。
    let non_leader = vec!["b".to_string(), "c".to_string()];
    assert_eq!(priority_wave(&team, &non_leader), non_leader);
}

#[test]
#[serial]
fn priority_wave_flat_mode_keeps_ready_set() {
    let mut team = test_team();
    team.coord_mode = CoordMode::Flat;
    let active = vec!["b".to_string(), "a".to_string(), "c".to_string()];
    // 扁平模式无优先级约束：多人就绪即并行。
    assert_eq!(priority_wave(&team, &active), active);
}

#[test]
#[serial]
fn progress_fingerprint_changes_with_board_or_consensus() {
    let base = progress_fingerprint(None, None, 0);
    let tasks = tasks_with(vec![task("调研", "b", TeamTaskStatus::Todo)]);
    let with_task = progress_fingerprint(Some(&tasks), None, 0);
    assert_ne!(base, with_task);
    // 状态推进 → 指纹变化。
    let mut tasks2 = tasks.clone();
    tasks2.tasks[0].status = TeamTaskStatus::Done;
    assert_ne!(with_task, progress_fingerprint(Some(&tasks2), None, 0));
    // 共识推进 → 指纹变化。
    let c = consensus(ConsensusState::AwaitingReview);
    assert_ne!(
        progress_fingerprint(Some(&tasks), None, 0),
        progress_fingerprint(Some(&tasks), Some(&c), 0)
    );
    // 协调日志增长 → 指纹变化。
    assert_ne!(
        progress_fingerprint(Some(&tasks), None, 0),
        progress_fingerprint(Some(&tasks), None, 3)
    );
}

#[test]
#[serial]
fn turn_info_section_carries_budget_and_directive() {
    let out = turn_info_section(2, 5, Some("你名下有待推进的任务：「A」。"));
    assert!(out.starts_with("## 轮次信息"));
    assert!(out.contains("当前第 2 轮 / 上限 5 轮，剩余 3 轮"));
    assert!(out.contains("本轮调度原因：你名下有待推进的任务：「A」。"));
    // 轮次超出上限（防御）不透出负数。
    let out = turn_info_section(7, 5, None);
    assert!(out.contains("剩余 0 轮"));
    // 无调度原因时省略该行。
    assert!(!out.contains("本轮调度原因"));
}

#[test]
#[serial]
fn compose_agent_prompt_has_four_sections_in_order() {
    let out = compose_agent_prompt(
        "## 你的团队身份\n成员A",
        1,
        4,
        Some("建板"),
        "任务板：共 0 项。",
    );
    let identity = out.find("## 你的团队身份").expect("身份节");
    let turn_info = out.find("## 轮次信息").expect("轮次信息节");
    let status = out.find("## 团队当前状态").expect("状态节");
    let discipline = out.find("## 协作纪律").expect("纪律节");
    assert!(identity < turn_info && turn_info < status && status < discipline);
    assert!(out.contains("当前第 1 轮 / 上限 4 轮，剩余 3 轮"));
    assert!(out.contains("本轮调度原因：建板"));
    assert!(out.contains("任务板：共 0 项。"));
    // 发布纪律：唯一出口 + 收尾文本不进流 + 交付物 Present 宣告。
    assert!(out.contains("唯一的对外发布出口"));
    assert!(out.contains("收尾文本不会进入团队消息流"));
    assert!(out.contains("用 Present 宣告核心交付物"));
    // 状态为空时省略状态节（不留空标题）。
    let out = compose_agent_prompt("简报", 1, 2, None, "  ");
    assert!(!out.contains("## 团队当前状态"));
}

#[test]
#[serial]
fn phase_directive_summary_truncates_first_line() {
    let team = test_team();
    let summary = phase_directive_summary(&team, "a", None, None);
    let summary = summary.expect("空任务板时规划者有指令");
    assert!(!summary.contains('\n'));
    assert!(summary.chars().count() <= 81);
}

#[test]
#[serial]
fn member_turn_reminder_tip_contains_delivery_and_budget_guidance() {
    let tip = member_turn_reminder_tip("成员A", 3, 8);
    // 面向目标成员 + 任务完成核心目标。
    assert!(tip.contains("[系统提示 → 成员A]"));
    assert!(tip.contains("任务完成为核心目标"));
    // 阶段性交付指引。
    assert!(tip.contains("阶段性交付"));
    assert!(tip.contains("更新任务板"));
    // 剩余轮数预算。
    assert!(tip.contains("当前第 3 轮 / 上限 8 轮"));
    assert!(tip.contains("剩余约 5 轮"));
}
