//! board_cache 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖：协调条目映射（system / team_action / member_message / 用户消息）、
//! 增量水位推进、快照按 ts 稳定排序。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{coord_board_line, BoardCache, BoardLine};
use crate::agent_team::model::{MemberPhase, MemberRole, TeamMember};
use crate::agent_team::team_session::TeamSessionEntry;

/// 构造成员（participant）。
fn member(id: &str) -> TeamMember {
    TeamMember {
        member_id: id.into(),
        name: format!("成员{id}"),
        role: MemberRole::Participant,
        background: "执行".into(),
        agent_id: None,
        model: None,
        is_leader: false,
        session_id: None,
        phase: MemberPhase::Active,
    }
}

/// 固定时间戳的协调条目（构造器打点为 now，测试直接指定 ts 保证确定性）。
fn coord_entry(
    kind: &str,
    member_id: Option<&str>,
    name: Option<&str>,
    text: &str,
    ts: u64,
) -> TeamSessionEntry {
    TeamSessionEntry {
        kind: kind.into(),
        member_id: member_id.map(str::to_string),
        name: name.map(str::to_string),
        target_id: None,
        target_name: None,
        text: text.into(),
        ts,
        turn: None,
    }
}

/// 协调条目映射：system、team_action、member_message 结构化保留、未知 kind 过滤；
/// 水位推进增量。
#[test]
fn coord_ingest_incremental() {
    let members = vec![member("b")];
    let mut cache = BoardCache::default();

    // 第一批：system + team_action。
    let batch1 = [
        coord_entry("system", None, None, "团队主题：X", 10),
        coord_entry("team_action", Some("a"), Some("成员a"), "创建了任务", 20),
    ];
    let lines: Vec<(u64, BoardLine)> = batch1
        .iter()
        .filter_map(|e| coord_board_line(e, &members).map(|l| (e.ts, l)))
        .collect();
    cache.push_coord(lines, batch1.len());
    assert_eq!(cache.coord_mark(), 2);
    assert_eq!(cache.snapshot().len(), 2);

    // 第二批：member_message + 旧抄录 kind（不进黑板）。
    let mut message =
        TeamSessionEntry::member_message("a", "成员a", Some("b"), Some("成员b"), "定向正文");
    message.ts = 40;
    let batch2 = [
        message,
        coord_entry("member_output", Some("a"), Some("成员a"), "旧抄录", 60),
    ];
    let lines: Vec<(u64, BoardLine)> = batch2
        .iter()
        .filter_map(|e| coord_board_line(e, &members).map(|l| (e.ts, l)))
        .collect();
    cache.push_coord(lines, cache.coord_mark() + batch2.len());
    assert_eq!(cache.coord_mark(), 4);
    assert_eq!(cache.snapshot().len(), 3, "旧抄录 kind 不进黑板");

    assert_eq!(
        cache.snapshot()[0].1,
        BoardLine::Text("[系统提示]:\n团队主题：X".into())
    );
    assert_eq!(
        cache.snapshot()[1].1,
        BoardLine::Text("[团队动作] 成员a：创建了任务".into())
    );
    assert_eq!(
        cache.snapshot()[2].1,
        BoardLine::Message {
            sender_id: "a".into(),
            sender_name: "成员a".into(),
            target_id: Some("b".into()),
            target_name: Some("成员b".into()),
            content: "定向正文".into(),
        }
    );
}

/// 用户消息（成员化）：以 `member_message` + `member_id=user` 落流，映射为
/// 用户发言行；含 mention 时追加定向提示。
#[test]
fn user_message_maps_to_user_line_with_mention_hint() {
    let members = vec![member("b")];
    let mut plain = TeamSessionEntry::user_message("请补充成本数据");
    plain.ts = 10;
    let line = coord_board_line(&plain, &members).expect("用户消息应进黑板");
    assert_eq!(
        line,
        BoardLine::Message {
            sender_id: "user".into(),
            sender_name: "用户".into(),
            target_id: None,
            target_name: None,
            content: "请补充成本数据".into(),
        }
    );

    let mut mentioned = TeamSessionEntry::user_message("@成员b(agent_id=b) 请给结论");
    mentioned.ts = 20;
    let line = coord_board_line(&mentioned, &members).expect("用户消息应进黑板");
    match line {
        BoardLine::Message { content, .. } => {
            assert!(content.contains("（定向提及：成员b —— 被提及成员请优先回应）"));
        }
        other => panic!("应为 Message 行，实际 {other:?}"),
    }
}

/// 旧版 `god_input` 条目（成员化前的用户消息通道）仍映射为系统提示行，
/// 含 mention 时追加定向提示——保证既有团队数据回放不丢消息。
#[test]
fn legacy_god_input_still_maps_with_mention_hint() {
    let members = vec![member("b")];
    let plain = coord_entry("god_input", None, None, "用户干预：加速", 10);
    assert_eq!(
        coord_board_line(&plain, &members).expect("旧条目应进黑板"),
        BoardLine::Text("[系统提示]:\n用户干预：加速".into())
    );
    let mentioned = coord_entry("god_input", None, None, "@成员b(agent_id=b) 请给结论", 20);
    match coord_board_line(&mentioned, &members).expect("旧条目应进黑板") {
        BoardLine::Text(text) => {
            assert!(text.contains("（定向提及：成员b —— 被提及成员请优先回应）"));
        }
        other => panic!("应为 Text 行，实际 {other:?}"),
    }
}

/// 成员交付宣告：映射为 `[交付宣告]` 黑板行（display + description 摘要），
/// 让队友与负责人在下一轮输入中感知交付物坐标。
#[test]
fn deliverables_entry_maps_to_board_line() {
    let members = vec![member("b")];
    let mut entry = TeamSessionEntry::team_deliverables(
        "a",
        "成员a",
        r#"{"member_id":"a","name":"成员a","turn":2,"files":[{"path":"C:/ws/.teams/t/report.md","display":"report.md","description":"分析报告"},{"path":"C:/ws/.teams/t/data.json","display":"data.json"}]}"#,
    );
    entry.ts = 10;
    assert_eq!(
        coord_board_line(&entry, &members).expect("交付宣告应进黑板"),
        BoardLine::Text("[交付宣告] 成员a：交付 2 个文件：report.md（分析报告）、data.json".into())
    );
}

/// 交付宣告载荷异常（非 JSON / files 为空）时回退原文，不丢宣告事实。
#[test]
fn deliverables_entry_falls_back_to_raw_text_on_bad_payload() {
    let members = vec![member("b")];
    let raw = coord_entry(
        "team_deliverables",
        Some("a"),
        Some("成员a"),
        "异常载荷",
        10,
    );
    assert_eq!(
        coord_board_line(&raw, &members).expect("交付宣告应进黑板"),
        BoardLine::Text("[交付宣告] 成员a：异常载荷".into())
    );
    let mut empty =
        TeamSessionEntry::team_deliverables("a", "成员a", r#"{"member_id":"a","files":[]}"#);
    empty.ts = 20;
    match coord_board_line(&empty, &members) {
        Some(BoardLine::Text(text)) => assert!(text.contains("交付宣告")),
        other => panic!("应为 Text 行，实际 {other:?}"),
    }
}

/// 快照按 ts 稳定排序（协调日志写入顺序与时间戳顺序可能不一致）。
#[test]
fn snapshot_sorts_by_ts() {
    let members = vec![member("b")];
    let mut cache = BoardCache::default();
    let batch = [
        coord_entry("system", None, None, "后写但更早", 30),
        coord_entry("system", None, None, "先写但更晚", 10),
    ];
    let lines: Vec<(u64, BoardLine)> = batch
        .iter()
        .filter_map(|e| coord_board_line(e, &members).map(|l| (e.ts, l)))
        .collect();
    cache.push_coord(lines, batch.len());
    let snapshot = cache.snapshot();
    assert_eq!(snapshot[0].0, 10);
    assert_eq!(snapshot[1].0, 30);
}
