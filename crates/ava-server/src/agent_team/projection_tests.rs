//! `projection` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serial_test::serial;

use crate::agent_team::model::{
    CoordMode, MemberPhase, MemberRole, TeamMember, TeamMode, WorkdirMode,
};
use ava_harness::transcript::{TranscriptBlock, TranscriptItem, TranscriptMessage};
use std::path::PathBuf;

/// 构造一条文本消息 item。
fn msg_item(uuid: &str, role: TranscriptRole, text: &str) -> TranscriptItem {
    TranscriptItem {
        item_type: "message".to_string(),
        uuid: Some(uuid.to_string()),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role,
            content: vec![TranscriptBlock::Text {
                text: text.to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

/// 成员定义（session_id 持久身份）。
fn member(member_id: &str, session_id: Option<&str>) -> TeamMember {
    TeamMember {
        member_id: member_id.to_string(),
        name: format!("成员{member_id}"),
        role: MemberRole::Participant,
        background: String::new(),
        agent_id: None,
        model: None,
        is_leader: false,
        session_id: session_id.map(str::to_string),
        phase: MemberPhase::Active,
    }
}

fn team_def(members: Vec<TeamMember>) -> TeamDef {
    TeamDef {
        team_id: "team-test".into(),
        name: "测试团队".into(),
        topic: "主题".into(),
        mode: TeamMode::Brainstorm,
        coord_mode: CoordMode::Flat,
        members,
        max_turns: 3,
        created_at: "0".into(),
        workspace_path: None,
        workdir_mode: WorkdirMode::TeamsSubdir,
        owner_uid: None,
    }
}

/// 成员 transcript 落盘到临时目录，返回 members_dir。
fn write_member_transcript(dir: &Path, session_id: &str, items: &[TranscriptItem]) -> PathBuf {
    let members_dir = dir.join("members");
    std::fs::create_dir_all(&members_dir).unwrap();
    let lines = items
        .iter()
        .map(|it| serde_json::to_string(it).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(members_dir.join(format!("{session_id}.jsonl")), lines).unwrap();
    members_dir
}

#[test]
#[serial]
fn uuid_ms_parses_ava_prefixed_timestamp() {
    assert_eq!(uuid_ms("ava-1234-abcdef"), 1234);
    assert_eq!(uuid_ms("no-prefix"), 0);
}

#[test]
#[serial]
fn projects_member_items_and_coordinator_entries() {
    let dir = std::env::temp_dir().join(format!("ava_projection_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    // 成员 transcript：两轮（user → assistant / user → tool）；user 不投影，
    // assistant/tool 归属对应轮次；无 session_id 的成员整体跳过。
    let items = vec![
        msg_item("ava-1000-a1", TranscriptRole::User, "黑板任务"),
        msg_item("ava-1100-a2", TranscriptRole::Assistant, "第一轮答复"),
        msg_item("ava-1200-a3", TranscriptRole::User, "继续"),
        msg_item("ava-1300-a4", TranscriptRole::Tool, "工具结果"),
    ];
    let members_dir = write_member_transcript(&dir, "s1", &items);

    let mut coordinator = TeamSession::load_or_create(&dir.join("team_sessions.jsonl")).unwrap();
    coordinator
        .append(TeamSessionEntry::god_input("上帝输入"))
        .unwrap();
    coordinator
        .append(TeamSessionEntry::system("系统通知"))
        .unwrap();
    coordinator
        .append(TeamSessionEntry::team_action(
            "member-s1",
            "成员member-s1",
            "创建任务",
        ))
        .unwrap();
    // 旧抄录副本：事实源已迁移到成员 transcript，投影时忽略。
    coordinator
        .append(TeamSessionEntry {
            kind: "member_output".into(),
            member_id: Some("member-s1".into()),
            name: Some("成员member-s1".into()),
            target_id: None,
            target_name: None,
            text: "旧抄录副本".into(),
            ts: 1700000000000,
            turn: None,
        })
        .unwrap();

    let team = team_def(vec![
        member("member-s1", Some("s1")),
        member("member-x", None),
    ]);
    let dtos = project_team_messages(&team, &members_dir, &coordinator, Path::new(""));
    let _ = std::fs::remove_dir_all(&dir);

    // 成员条目（uuid 毫秒远小于协调条目 now_millis）在前，时间升序；
    // 协调条目 id 携带动态毫秒 ts，按前缀/后缀断言。
    let ids: Vec<&str> = dtos.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(&ids[..2], ["ava-1100-a2", "ava-1300-a4"]);
    assert!(ids[2].starts_with("god_input-"));
    assert!(ids[3].starts_with("system-"));
    assert!(ids[4].ends_with("-member-s1") && ids[4].starts_with("team_action-"));
    assert_eq!(ids.len(), 5);

    let assistant = &dtos[0];
    assert_eq!(assistant.role, "assistant");
    assert_eq!(assistant.sender.as_deref(), Some("成员member-s1"));
    assert_eq!(assistant.team_turn, Some(1));
    let sub = assistant.subagent.as_ref().unwrap();
    assert_eq!(sub.agent_id, "member-s1");
    assert_eq!(sub.label, "成员member-s1");

    let tool = &dtos[1];
    assert_eq!(tool.role, "tool");
    assert_eq!(tool.team_turn, Some(2));

    let god = &dtos[2];
    assert_eq!(god.role, "user");
    assert_eq!(god.content, "上帝输入");
    assert!(god.sender.is_none() && god.subagent.is_none());

    let system = &dtos[3];
    assert_eq!(system.role, "notice");
    assert_eq!(system.notice.as_ref().unwrap().kind, "system");

    let action = &dtos[4];
    assert_eq!(action.sender.as_deref(), Some("成员member-s1"));
    assert_eq!(action.notice.as_ref().unwrap().kind, "team_action");
}

#[test]
#[serial]
fn projects_member_message_as_direct_notice() {
    let dir = std::env::temp_dir().join(format!("ava_projection_dm_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut coordinator = TeamSession::load_or_create(&dir.join("team_sessions.jsonl")).unwrap();
    coordinator
        .append(TeamSessionEntry::member_message(
            "m1",
            "成员member-m1",
            Some("m2"),
            Some("成员member-m2"),
            "请把数据发我",
        ))
        .unwrap();
    let team = team_def(vec![member("member-m1", Some("s1"))]);
    let dtos = project_team_messages(&team, &dir, &coordinator, Path::new(""));
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(dtos.len(), 1);
    let dto = &dtos[0];
    assert_eq!(dto.role, "notice");
    assert_eq!(dto.sender.as_deref(), Some("成员member-m1"));
    let notice = dto.notice.as_ref().unwrap();
    assert_eq!(notice.kind, "team_direct_message");
    let payload: serde_json::Value = serde_json::from_str(&notice.text).unwrap();
    assert_eq!(payload["sender_id"], "m1");
    assert_eq!(payload["sender_name"], "成员member-m1");
    assert_eq!(payload["target_id"], "m2");
    assert_eq!(payload["target_name"], "成员member-m2");
    assert_eq!(payload["content"], "请把数据发我");
}
