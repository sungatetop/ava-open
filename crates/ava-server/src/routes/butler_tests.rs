//! `butler` 路由模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{
    card_member_action, card_team_action, parse_budget, parse_card_enum, resolve_confirm_workspace,
    validate_hhmm, CardActionBody,
};
use ava_server::agent_team::model::{CoordMode, MemberRole, TeamMode};
use ava_server::butler::conversation::{append_in, load_in, ConversationEntry, TeamCardMeta};
use ava_harness::transcript::UserPartition;
use serde_json::json;

#[test]
fn hhmm_accepts_valid_times() {
    for s in ["00:00", "23:59", "07:30", "23:00"] {
        assert!(validate_hhmm(s).is_ok(), "应接受合法时间 {s:?}");
    }
}

#[test]
fn hhmm_rejects_out_of_range_components() {
    assert!(validate_hhmm("25:00").is_err(), "小时超 23 应拒绝");
    assert!(validate_hhmm("12:60").is_err(), "分钟超 59 应拒绝");
    assert!(validate_hhmm("99:99").is_err(), "双超界应拒绝");
}

#[test]
fn hhmm_rejects_malformed_shapes() {
    assert!(validate_hhmm("7:30").is_err(), "缺前导零应拒绝");
    assert!(validate_hhmm("07-30").is_err(), "分隔符应拒绝");
    assert!(validate_hhmm("07:3").is_err(), "长度不足应拒绝");
    assert!(validate_hhmm("").is_err(), "空串应拒绝");
    assert!(validate_hhmm("aa:bb").is_err(), "非数字应拒绝");
    assert!(validate_hhmm("０７:30").is_err(), "全角数字应拒绝");
}

#[test]
fn budget_accepts_valid_and_fills_missing_fields_with_defaults() {
    let b = parse_budget(&json!({
        "max_dispatches_per_day": 10,
        "soft_cost_cents": 100,
        "hard_cost_cents": 300,
        "soft_minutes": 60,
        "hard_minutes": 180,
    }))
    .expect("合法预算应接受");
    assert_eq!((b.max_dispatches_per_day, b.hard_minutes), (10, 180));
    // 部分字段缺省 → 其余取缺省档（整体替换语义）。
    let partial = parse_budget(&json!({ "max_dispatches_per_day": 3 })).expect("部分字段应接受");
    assert_eq!(
        partial,
        super::BudgetConfig {
            max_dispatches_per_day: 3,
            ..super::BudgetConfig::default()
        }
    );
    // 0 表示该维度不限。
    assert!(parse_budget(&json!({ "max_dispatches_per_day": 0, "hard_cost_cents": 0 })).is_ok());
}

#[test]
fn budget_rejects_inverted_thresholds_and_oversized_dispatch_cap() {
    let err = parse_budget(&json!({
        "soft_cost_cents": 600,
        "hard_cost_cents": 500,
    }))
    .unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("soft_cost_cents"), "{err:?}");

    let err = parse_budget(&json!({
        "soft_minutes": 300,
        "hard_minutes": 120,
    }))
    .unwrap_err();
    assert!(err.1.contains("soft_minutes"), "{err:?}");

    let err = parse_budget(&json!({ "max_dispatches_per_day": 201 })).unwrap_err();
    assert!(err.1.contains("max_dispatches_per_day"), "{err:?}");

    // 类型不符 / 负数一律 400（非负由字段类型保证）。
    assert!(parse_budget(&json!({ "soft_cost_cents": -1 })).is_err());
    assert!(parse_budget(&json!({ "soft_cost_cents": "很多" })).is_err());
    // 硬阈值 0（不限）时允许软阈值独立生效。
    assert!(parse_budget(&json!({ "soft_cost_cents": 600, "hard_cost_cents": 0 })).is_ok());
}

// —— 团队卡片操作（ADR-013 D1 阶段 B）——

/// 卡片测试用临时目录（独立目录防并行冲突）。
fn card_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_butler_card_{}_{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 卡片操作请求体（未提供字段一律 None）。
fn card_body(entry_id: &str, action: &str) -> CardActionBody {
    CardActionBody {
        entry_id: entry_id.to_string(),
        action: action.to_string(),
        name: None,
        role: None,
        background: None,
        model: None,
        topic: None,
        mode: None,
        coord_mode: None,
        max_turns: None,
        workdir_mode: None,
    }
}

/// 成员卡条目（planner 小张）。
fn member_entry(id: &str) -> ConversationEntry {
    ConversationEntry {
        id: id.to_string(),
        role: "butler".to_string(),
        kind: "team_member_card".to_string(),
        content: "成员卡：小张 · planner".to_string(),
        level: None,
        session_id: None,
        proposal: None,
        card: Some(TeamCardMeta::Member {
            name: "小张".to_string(),
            role: "planner".to_string(),
            background: Some("负责拆解".to_string()),
            model: Some("Qwen3.8-27B".to_string()),
            removed: false,
        }),
        ts: "1000".to_string(),
    }
}

/// 团队卡条目（攻坚队，引用给定成员卡条目 id）。
fn team_entry(id: &str, member_ids: &[&str]) -> ConversationEntry {
    ConversationEntry {
        id: id.to_string(),
        role: "butler".to_string(),
        kind: "team_card".to_string(),
        content: format!(
            "团队卡：《攻坚队》 · collaboration · {} 位成员 · pending",
            member_ids.len()
        ),
        level: None,
        session_id: None,
        proposal: None,
        card: Some(TeamCardMeta::Team {
            name: "攻坚队".to_string(),
            topic: "修复登录".to_string(),
            mode: "collaboration".to_string(),
            coord_mode: None,
            max_turns: None,
            workdir_mode: None,
            workspace_path: None,
            member_entry_ids: member_ids.iter().map(|s| (*s).to_string()).collect(),
            status: "pending".to_string(),
            team_id: None,
        }),
        ts: "1001".to_string(),
    }
}

#[test]
fn card_member_action_updates_fields_and_preserves_entry_on_remove() {
    let dir = card_temp_dir("member_update");
    let partition = UserPartition::public(&dir);
    append_in(&partition, &member_entry("m1")).unwrap();

    // update：name 去空白、role 合法覆盖、background/model 空串清除。
    let body = CardActionBody {
        name: Some("  小小张  ".to_string()),
        role: Some("worker".to_string()),
        background: Some("".to_string()),
        model: Some("".to_string()),
        ..card_body("m1", "update_member")
    };
    let updated = card_member_action(&partition, &body, member_entry("m1")).unwrap();
    assert_eq!(updated.content, "成员卡：小小张 · worker");
    assert!(
        matches!(updated.card, Some(TeamCardMeta::Member { removed: false, .. })),
        "update 不改 removed 标记"
    );
    let persisted = load_in(&partition);
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0], updated, "落盘条目应与返回一致");

    // remove：只置 removed 标记，条目保留（日志可回看），其余字段原样。
    let updated =
        card_member_action(&partition, &card_body("m1", "remove_member"), updated).unwrap();
    assert_eq!(load_in(&partition).len(), 1, "移除不应删条目");
    let Some(TeamCardMeta::Member {
        name,
        role,
        background,
        model,
        removed,
    }) = updated.card
    else {
        panic!("remove 后成员卡元信息应保留");
    };
    assert_eq!(
        (name.as_str(), role.as_str(), removed),
        ("小小张", "worker", true)
    );
    assert_eq!(
        (background.as_deref(), model.as_deref()),
        (None, None),
        "update 空串清除的字段在 remove 后保持 None"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_member_action_rejects_non_member_entry_and_bad_role() {
    let dir = card_temp_dir("member_reject");
    let partition = UserPartition::public(&dir);
    let mut text_entry = member_entry("m1");
    text_entry.kind = "text".to_string();
    text_entry.card = None;
    text_entry.content = "普通消息".to_string();
    append_in(&partition, &text_entry).unwrap();

    // kind/card 双校验：非成员卡条目 400。
    let err = card_member_action(&partition, &card_body("m1", "update_member"), text_entry)
        .unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("不是成员卡"), "{err:?}");

    // role 预校验失败 400，且卡片保持原值（未写盘）。
    append_in(&partition, &member_entry("m2")).unwrap();
    let body = CardActionBody {
        role: Some("chief".to_string()),
        ..card_body("m2", "update_member")
    };
    let err = card_member_action(&partition, &body, member_entry("m2")).unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("role 不合法"), "{err:?}");
    let card = load_in(&partition)
        .into_iter()
        .find(|e| e.id == "m2")
        .unwrap();
    let Some(TeamCardMeta::Member { role, .. }) = card.card else {
        panic!("成员卡元信息应保留");
    };
    assert_eq!(role, "planner", "预校验失败不应写盘");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_team_action_updates_fields_then_cancels() {
    let dir = card_temp_dir("team_update");
    let partition = UserPartition::public(&dir);
    append_in(&partition, &member_entry("m1")).unwrap();
    append_in(&partition, &team_entry("t1", &["m1"])).unwrap();

    let body = CardActionBody {
        topic: Some("  新主题  ".to_string()),
        mode: Some("debate".to_string()),
        coord_mode: Some("leader_driven".to_string()),
        max_turns: Some(8),
        workdir_mode: Some("workspace_root".to_string()),
        ..card_body("t1", "update_team")
    };
    let updated = card_team_action(&partition, &body, team_entry("t1", &["m1"])).unwrap();
    assert_eq!(updated.content, "团队卡：《攻坚队》 · debate · 1 位成员 · pending");
    assert!(
        matches!(updated.card, Some(TeamCardMeta::Team { ref status, .. }) if status == "pending"),
        "update 不改状态"
    );
    let persisted = load_in(&partition).into_iter().find(|e| e.id == "t1").unwrap();
    assert_eq!(persisted, updated, "落盘条目应与返回一致");

    // cancel：仅置 cancelled，其余字段不动。
    let updated = card_team_action(&partition, &card_body("t1", "cancel_team"), updated).unwrap();
    let Some(TeamCardMeta::Team {
        name,
        topic,
        mode,
        coord_mode,
        max_turns,
        workdir_mode,
        workspace_path,
        member_entry_ids,
        status,
        team_id,
    }) = updated.card
    else {
        panic!("cancel 后团队卡元信息应保留");
    };
    assert_eq!(name, "攻坚队");
    assert_eq!(topic, "新主题");
    assert_eq!(mode, "debate");
    assert_eq!(coord_mode.as_deref(), Some("leader_driven"));
    assert_eq!(max_turns, Some(8));
    assert_eq!(workdir_mode.as_deref(), Some("workspace_root"));
    assert_eq!(workspace_path, None, "update/cancel 不改只读绑定字段");
    assert_eq!(member_entry_ids, vec!["m1".to_string()]);
    assert_eq!(status, "cancelled");
    assert_eq!(team_id, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_team_action_preserves_readonly_workspace_path() {
    // ADR-017 D1：workspace_path 为发卡时绑定只读字段，update_team 不覆盖。
    let dir = card_temp_dir("team_ws_readonly");
    let partition = UserPartition::public(&dir);
    let mut entry = team_entry("t1", &["m1"]);
    if let Some(TeamCardMeta::Team { workspace_path, .. }) = entry.card.as_mut() {
        *workspace_path = Some("C:/ws/card".to_string());
    }
    append_in(&partition, &entry).unwrap();

    let body = CardActionBody {
        workdir_mode: Some("workspace_root".to_string()),
        ..card_body("t1", "update_team")
    };
    let updated = card_team_action(&partition, &body, entry).unwrap();
    let Some(TeamCardMeta::Team { workspace_path, .. }) = updated.card.clone() else {
        panic!("团队卡元信息应保留");
    };
    assert_eq!(
        workspace_path.as_deref(),
        Some("C:/ws/card"),
        "update_team 不改 workspace_path"
    );
    let persisted = load_in(&partition).into_iter().find(|e| e.id == "t1").unwrap();
    assert_eq!(persisted, updated, "落盘条目应与返回一致");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolve_confirm_workspace_prefers_card_then_active_then_fallback() {
    // ADR-017 D1 确认链路三档回退：卡片路径（trim）→ 激活工作区 → 主工作区。
    let active = std::path::Path::new("C:/ws/active");
    let fallback = std::path::Path::new("C:/ws/root");
    assert_eq!(
        resolve_confirm_workspace(Some("  C:/ws/card  "), Some(active), fallback),
        std::path::PathBuf::from("C:/ws/card"),
        "卡片路径优先且去空白"
    );
    assert_eq!(
        resolve_confirm_workspace(Some("   "), Some(active), fallback),
        active.to_path_buf(),
        "卡片空白串视同缺省，回退激活工作区"
    );
    assert_eq!(
        resolve_confirm_workspace(None, Some(active), fallback),
        active.to_path_buf(),
        "无卡片路径回退激活工作区"
    );
    assert_eq!(
        resolve_confirm_workspace(None, None, fallback),
        fallback.to_path_buf(),
        "激活工作区缺省回退主工作区"
    );
}

#[test]
fn card_team_action_rejects_bad_enum_and_non_team_entry() {
    let dir = card_temp_dir("team_reject");
    let partition = UserPartition::public(&dir);
    append_in(&partition, &team_entry("t1", &["m1"])).unwrap();

    // mode 预校验失败 400 且不写盘。
    let body = CardActionBody {
        mode: Some("yoga".to_string()),
        ..card_body("t1", "update_team")
    };
    let err = card_team_action(&partition, &body, team_entry("t1", &["m1"])).unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("mode 不合法"), "{err:?}");
    let persisted = load_in(&partition).into_iter().find(|e| e.id == "t1").unwrap();
    assert_eq!(
        persisted.content,
        "团队卡：《攻坚队》 · collaboration · 1 位成员 · pending",
        "预校验失败不应写盘"
    );

    // 非团队卡条目 400。
    let err = card_team_action(
        &partition,
        &card_body("m1", "update_team"),
        member_entry("m1"),
    )
    .unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("不是团队卡"), "{err:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_card_enum_maps_and_rejects() {
    assert_eq!(
        parse_card_enum::<MemberRole>("planner", "role").unwrap(),
        MemberRole::Planner
    );
    assert_eq!(
        parse_card_enum::<TeamMode>(" collaboration ", "mode").unwrap(),
        TeamMode::Collaboration,
        "首尾空白应去除"
    );
    assert_eq!(
        parse_card_enum::<CoordMode>("leader_driven", "coord_mode").unwrap(),
        CoordMode::LeaderDriven
    );
    let err = parse_card_enum::<MemberRole>("chief", "role").unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("role 不合法: chief"), "{err:?}");
}

#[test]
fn effective_team_max_turns_falls_back_to_default_on_zero_or_none() {
    use super::effective_team_max_turns;
    // 平台语义：max_turns 为正整数、无「无限」（agent_team create 拒 0）；
    // 卡片缺省（None）与旧卡片的 0 兜底缺省档 10，正整数原样透传。
    assert_eq!(effective_team_max_turns(None), 10);
    assert_eq!(effective_team_max_turns(Some(0)), 10);
    assert_eq!(effective_team_max_turns(Some(5)), 5);
    assert_eq!(effective_team_max_turns(Some(30)), 30);
}
