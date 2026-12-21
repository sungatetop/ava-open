//! `conversation` 模块单元测试（append/load 尾部窗口分页与关键词检索）。

use super::{
    append_in, load_since_in, load_window_in, search_in, update_in, ConversationEntry,
    TeamCardMeta, CONVERSATION_FILE,
};
use serde_json::json;
use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::fs;
use std::path::Path;

use super::BUTLER_DIR;

/// 构造条目（content 为唯一区分位；role 交替）。
fn entry(content: &str) -> ConversationEntry {
    ConversationEntry {
        id: format!("id-{content}"),
        role: "user".to_string(),
        kind: "text".to_string(),
        content: content.to_string(),
        level: None,
        session_id: None,
        proposal: None,
        card: None,
        ts: "1794021224229".to_string(),
    }
}

/// 建临时数据目录并写入 n 条消息（内容 m0..m{n-1}）。
fn seeded_dir(tag: &str, n: usize) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_conv_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for i in 0..n {
        append_in(&UserPartition::public(&dir), &entry(&format!("m{i}"))).unwrap();
    }
    assert!(dir.join(BUTLER_DIR).join(CONVERSATION_FILE).exists());
    dir
}

#[test]
#[serial]
fn load_window_returns_tail_in_order_and_reports_more() {
    let dir = seeded_dir("window", 5);
    // 最近 2 条（m3、m4），仍有更早条目。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 0, 2);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].content, "m3");
    assert_eq!(entries[1].content, "m4");
    assert!(has_more);
    // offset=2 再取 2 条（m1、m2），仍有更早。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 2, 2);
    assert_eq!(
        entries
            .iter()
            .map(|e| e.content.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );
    assert!(has_more);
    // offset 越过头部：窗口收紧且 has_more=false。
    let (entries, has_more) = load_window_in(&UserPartition::public(&dir), 4, 10);
    assert_eq!(entries[0].content, "m0");
    assert!(!has_more);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_window_on_missing_dir_is_empty_without_more() {
    let dir = Path::new("Z:\\ava_definitely_missing_conv_dir");
    let (entries, has_more) = load_window_in(&UserPartition::public(dir), 0, 10);
    assert!(entries.is_empty());
    assert!(!has_more);
}

#[test]
#[serial]
fn load_since_returns_entries_after_cursor_and_caps_limit() {
    let dir = std::env::temp_dir().join(format!("ava_conv_since_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (i, ts) in ["1000", "2000", "3000", "4000"].iter().enumerate() {
        let mut e = entry(&format!("n{i}"));
        e.ts = (*ts).to_string();
        append_in(&UserPartition::public(&dir), &e).unwrap();
    }
    // 游标 2000：只回 3000 / 4000 两条。
    let hits = load_since_in(&UserPartition::public(&dir), 2000, 500);
    assert_eq!(
        hits.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
        vec!["n2", "n3"]
    );
    // limit 生效时保留最近 N 条。
    let hits = load_since_in(&UserPartition::public(&dir), 0, 2);
    assert_eq!(
        hits.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
        vec!["n2", "n3"]
    );
    // 游标在尾部：无新增。
    assert!(load_since_in(&UserPartition::public(&dir), 4000, 500).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn search_matches_case_insensitive_and_returns_total() {
    let dir = std::env::temp_dir().join(format!("ava_conv_search_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    append_in(&UserPartition::public(&dir), &entry("Deploy Report")).unwrap();
    append_in(&UserPartition::public(&dir), &entry("deploy 计划")).unwrap();
    append_in(&UserPartition::public(&dir), &entry("无关内容")).unwrap();
    // 大小写不敏感子串命中 2 条，时间正序。
    let (hits, total) = search_in(&UserPartition::public(&dir), "DEPLOY", 10);
    assert_eq!(total, 2);
    assert_eq!(hits[0].content, "Deploy Report");
    assert_eq!(hits[1].content, "deploy 计划");
    // limit=1 只回最近 1 条，total 仍为全量命中数。
    let (hits, total) = search_in(&UserPartition::public(&dir), "deploy", 1);
    assert_eq!(total, 2);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].content, "deploy 计划");
    // 无命中。
    let (hits, total) = search_in(&UserPartition::public(&dir), "不存在", 10);
    assert_eq!((hits.len(), total), (0, 0));
    let _ = fs::remove_dir_all(&dir);
}

// ── 用户分区与旧文件搬迁（UX 报告 10.5） ─────────────────────────

#[test]
#[serial]
fn missing_legacy_machine_log_is_noop() {
    let dir = std::env::temp_dir().join(format!("ava_conv_missing_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let user = UserPartition::for_user(&dir, "uid-conv-missing").unwrap();

    // 新用户没有旧机器级日志：读取返回空态，且不创建分区对话目录或触发迁移读取。
    let (entries, has_more) = load_window_in(&user, 0, 10);
    assert!(entries.is_empty());
    assert!(!has_more);
    assert!(!dir
        .join("users")
        .join("uid-conv-missing")
        .join(BUTLER_DIR)
        .exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn legacy_machine_log_migrates_into_user_partition() {
    let dir = std::env::temp_dir().join(format!("ava_conv_migrate_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // 未登录态先落两条旧机器级历史。
    append_in(&UserPartition::public(&dir), &entry("old-1")).unwrap();
    append_in(&UserPartition::public(&dir), &entry("old-2")).unwrap();
    let legacy = dir.join(BUTLER_DIR).join(CONVERSATION_FILE);
    let partition_file = dir
        .join("users")
        .join("uid-conv-migrate")
        .join(BUTLER_DIR)
        .join(CONVERSATION_FILE);

    let user = UserPartition::for_user(&dir, "uid-conv-migrate").unwrap();
    // 登录态首次读取触发搬迁：旧历史在分区读取路径下可见。
    let (entries, _) = load_window_in(&user, 0, 10);
    assert_eq!(
        entries
            .iter()
            .map(|e| e.content.as_str())
            .collect::<Vec<_>>(),
        vec!["old-1", "old-2"]
    );
    assert!(partition_file.exists(), "分区文件应已落盘");
    assert!(
        legacy.exists(),
        "复制式搬迁保留旧文件（不与运行中写句柄竞争）"
    );
    // 幂等：删除旧文件后新发言追加进分区（不再回落机器级）。
    fs::remove_file(&legacy).unwrap();
    append_in(&user, &entry("new-1")).unwrap();
    let (entries, _) = load_window_in(&user, 0, 10);
    assert_eq!(entries.last().unwrap().content, "new-1");
    assert!(!legacy.exists(), "删除旧文件后不再回落机器级");
    let _ = fs::remove_dir_all(&dir);
}

// ── 团队卡片元信息与原位更新（ADR-013 D1 阶段 B） ─────────────────

#[test]
#[serial]
fn team_card_meta_roundtrips_with_card_type_tag() {
    let member = TeamCardMeta::Member {
        name: "小张".to_string(),
        role: "planner".to_string(),
        background: Some("负责拆解任务".to_string()),
        model: None,
        removed: false,
    };
    let raw = serde_json::to_value(&member).unwrap();
    assert_eq!(raw["card_type"], json!("member"), "tag 应区分成员卡/团队卡");
    assert_eq!(raw["name"], json!("小张"));
    assert_eq!(raw["removed"], json!(false));
    assert!(raw.get("model").is_none(), "None 字段不序列化");
    assert_eq!(
        serde_json::from_value::<TeamCardMeta>(raw).unwrap(),
        member,
        "序列化往返应还原成员卡"
    );

    let team = TeamCardMeta::Team {
        name: "攻坚队".to_string(),
        topic: "修复登录".to_string(),
        mode: "collaboration".to_string(),
        coord_mode: Some("leader_driven".to_string()),
        max_turns: Some(6),
        workdir_mode: None,
        workspace_path: None,
        member_entry_ids: vec!["e1".to_string(), "e2".to_string()],
        status: "pending".to_string(),
        team_id: None,
    };
    let raw = serde_json::to_value(&team).unwrap();
    assert_eq!(raw["card_type"], json!("team"));
    assert_eq!(raw["status"], json!("pending"));
    assert_eq!(raw["member_entry_ids"], json!(["e1", "e2"]));
    assert!(
        raw.get("workspace_path").is_none(),
        "None 的 workspace_path 不序列化（旧形态兼容）"
    );
    assert_eq!(serde_json::from_value::<TeamCardMeta>(raw).unwrap(), team);

    // 摘要正文：raw 枚举值不本地化（前端映射）。
    assert_eq!(member.summary(), "成员卡：小张 · planner");
    assert_eq!(
        team.summary(),
        "团队卡：《攻坚队》 · collaboration · 2 位成员 · pending"
    );
}

#[test]
#[serial]
fn team_card_workspace_path_roundtrips_and_legacy_json_defaults_to_none() {
    // ADR-017 D1：含 workspace_path 的团队卡序列化往返。
    let team = TeamCardMeta::Team {
        name: "攻坚队".to_string(),
        topic: "修复登录".to_string(),
        mode: "collaboration".to_string(),
        coord_mode: None,
        max_turns: None,
        workdir_mode: None,
        workspace_path: Some("c:/work/demo".to_string()),
        member_entry_ids: vec!["e1".to_string()],
        status: "pending".to_string(),
        team_id: None,
    };
    let raw = serde_json::to_value(&team).unwrap();
    assert_eq!(raw["workspace_path"], json!("c:/work/demo"));
    assert_eq!(serde_json::from_value::<TeamCardMeta>(raw).unwrap(), team);
    assert_eq!(
        team.summary(),
        "团队卡：《攻坚队》 · collaboration · 1 位成员 · pending",
        "workspace_path 不进入摘要正文"
    );

    // 旧 JSON（无 workspace_path 字段）反序列化为 None。
    let legacy = json!({
        "card_type": "team",
        "name": "攻坚队",
        "topic": "修复登录",
        "mode": "collaboration",
        "coord_mode": null,
        "max_turns": null,
        "workdir_mode": null,
        "member_entry_ids": ["e1"],
        "status": "pending",
        "team_id": null
    });
    let parsed: TeamCardMeta = serde_json::from_value(legacy).unwrap();
    assert!(
        matches!(parsed, TeamCardMeta::Team { workspace_path: None, .. }),
        "旧卡缺 workspace_path 应还原为 None"
    );
}

#[test]
#[serial]
fn legacy_entry_without_card_field_deserializes_to_none() {
    // 阶段 B 之前落盘的旧条目无 card 字段：serde(default) 应还原为 None。
    let line = r#"{"id":"e1","role":"user","kind":"text","content":"你好","ts":"1000"}"#;
    let parsed: ConversationEntry = serde_json::from_str(line).unwrap();
    assert_eq!(parsed.card, None);
}

#[test]
#[serial]
fn update_in_rewrites_matching_entry_and_keeps_others() {
    let dir = seeded_dir("upd_hit", 3);
    let partition = UserPartition::public(&dir);
    let updated = update_in(&partition, "id-m1", |e| {
        e.card = Some(TeamCardMeta::Member {
            name: "小张".to_string(),
            role: "worker".to_string(),
            background: None,
            model: None,
            removed: false,
        });
        e.content = e
            .card
            .as_ref()
            .map(TeamCardMeta::summary)
            .unwrap_or_default();
    })
    .unwrap()
    .expect("命中条目应返回更新后的值");
    assert_eq!(updated.id, "id-m1");
    assert_eq!(updated.content, "成员卡：小张 · worker");

    // 其他条目原样保留；命中条目带卡片。
    let all = super::load_in(&partition);
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].content, "m0");
    assert_eq!(all[1].content, "成员卡：小张 · worker");
    assert_eq!(all[2].content, "m2");
    assert!(all[0].card.is_none());
    assert!(all[1].card.is_some());
    assert!(all[2].card.is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn update_in_keeps_corrupted_lines_untouched() {
    let dir = seeded_dir("upd_corrupt", 2);
    let file = dir.join(BUTLER_DIR).join(CONVERSATION_FILE);
    {
        use std::io::Write as _;
        let mut f = fs::OpenOptions::new().append(true).open(&file).unwrap();
        write!(f, "{{\"id\":\"broken\"").unwrap();
    }
    let partition = UserPartition::public(&dir);
    let updated = update_in(&partition, "id-m0", |e| {
        e.content = "已更新".to_string();
    })
    .unwrap();
    assert!(updated.is_some());

    // 损坏行原样保留，可解析条目仍 2 条且首条已更新。
    let raw = fs::read_to_string(&file).unwrap();
    assert!(raw.contains("{\"id\":\"broken\""), "损坏行应原样保留");
    let (entries, _) = load_window_in(&partition, 0, 10);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].content, "已更新");
    assert_eq!(entries[1].content, "m1");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn update_in_miss_or_missing_file_returns_none() {
    let dir = seeded_dir("upd_miss", 1);
    let partition = UserPartition::public(&dir);
    let updated = update_in(&partition, "id-nope", |e| {
        e.content = "不应生效".to_string();
    })
    .unwrap();
    assert!(updated.is_none(), "未命中返回 None");
    assert_eq!(super::load_in(&partition)[0].content, "m0", "未命中不改写");
    let _ = fs::remove_dir_all(&dir);

    // 文件缺失：Ok(None)，不创建文件。
    let empty = std::env::temp_dir().join(format!("ava_conv_upd_empty_{}", std::process::id()));
    let _ = fs::remove_dir_all(&empty);
    let updated = update_in(&UserPartition::public(&empty), "id-x", |_| {}).unwrap();
    assert!(updated.is_none());
    assert!(!empty.join(BUTLER_DIR).join(CONVERSATION_FILE).exists());
    let _ = fs::remove_dir_all(&empty);
}
