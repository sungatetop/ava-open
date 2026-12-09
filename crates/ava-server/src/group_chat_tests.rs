//! `group_chat` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

#[test]
#[serial]
fn should_wakeup_gates() {
    let agent = "ava-me";
    let name = "实例A";
    // 自己的消息（未被 @）不唤起，防 echo。
    assert!(!GroupChatService::should_wakeup(
        POLICY_MENTION_ONLY,
        "user",
        agent,
        &[],
        agent,
        name,
        "hi",
    ));
    // @自己：显式提及覆盖自身消息防护（用户在群里 @ 本实例即唤起自己的智能体）。
    assert!(GroupChatService::should_wakeup(
        POLICY_MENTION_ONLY,
        "user",
        agent,
        &[agent.to_string()],
        agent,
        name,
        "@实例A 帮我总结",
    ));
    // 显式 @ 覆盖一切策略（含 mute 与 auto 链防护）。
    for policy in [POLICY_MENTION_ONLY, POLICY_SMART, POLICY_MUTE] {
        assert!(GroupChatService::should_wakeup(
            policy,
            "user",
            "other",
            &[agent.to_string()],
            agent,
            name,
            "hi",
        ));
        assert!(GroupChatService::should_wakeup(
            policy,
            "auto",
            "other",
            &[agent.to_string()],
            agent,
            name,
            "hi",
        ));
    }
    // mention_only：未被 @ 不唤起。
    assert!(!GroupChatService::should_wakeup(
        POLICY_MENTION_ONLY,
        "user",
        "other",
        &[],
        agent,
        name,
        "在吗",
    ));
    // auto 不触发 auto（未被 @）。
    assert!(!GroupChatService::should_wakeup(
        POLICY_SMART,
        "auto",
        "other",
        &[],
        agent,
        name,
        format!("你好 {name}").as_str(),
    ));
    // smart：内容包含实例名才唤起。
    assert!(GroupChatService::should_wakeup(
        POLICY_SMART,
        "user",
        "other",
        &[],
        agent,
        name,
        "请问 实例A 意见如何",
    ));
    assert!(!GroupChatService::should_wakeup(
        POLICY_SMART,
        "user",
        "other",
        &[],
        agent,
        name,
        "大家觉得呢",
    ));
}

fn service_with_temp_dir(name: &str) -> (Arc<GroupChatService>, std::path::PathBuf, UserPartition) {
    let dir = std::env::temp_dir().join(format!("ava_group_chat_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (tx, _rx) = broadcast::channel(64);
    let service = GroupChatService::new(
        &dir,
        "http://127.0.0.1:59999",
        "agent-square-websocket-shared-32",
        "ava-test",
        "测试实例",
        tx,
        crate::seat::SeatSlot::new(),
    );
    let partition = UserPartition::public(&dir);
    (service, dir, partition)
}

#[tokio::test]
#[serial]
async fn restore_toolkit_rebuilds_group_tools() {
    let (service, dir, partition) = service_with_temp_dir("restore_toolkit");
    service.store_in(&partition).upsert(GroupMirror {
        id: "g-1".to_string(),
        name: "群".to_string(),
        owner_id: "other".to_string(),
        my_role: "member".to_string(),
        my_status: "Joined".to_string(),
        members: Vec::new(),
        created_at: 0,
        unread: 0,
        last_read_id: None,
        policy: POLICY_MENTION_ONLY.to_string(),
    });
    service
        .store_in(&partition)
        .set_session_binding("g-1", "sess-1");

    // 命中绑定：重建与创建路径一致的 6 个群工具。
    let tools = service.restore_toolkit(&partition, "sess-1").unwrap();
    let mut names: Vec<String> = tools.iter().map(|t| t.definition().name).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "DownloadGroupFile",
            "ListGroupFiles",
            "ListGroupMembers",
            "QueryGroupMessages",
            "SendGroupMessage",
            "UploadGroupFile",
        ]
    );
    // 未绑定会话 → None（调用方降级为空附加工具）。
    assert!(service.restore_toolkit(&partition, "sess-none").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ── mentions 归一化 ─────────────────────────────────────────────────────────

fn member(peer_id: &str, name: &str) -> MirrorMember {
    MirrorMember {
        peer_id: peer_id.to_string(),
        name: name.to_string(),
        role: "member".to_string(),
        status: "Joined".to_string(),
        is_self: false,
    }
}

/// 裸名按正文解析（长名优先）、与显式入参并集去重、非法 id 丢弃。
#[test]
#[serial]
fn resolve_mentions_merges_bare_names_and_provided_ids() {
    let members = vec![
        member("a-1", "张三"),
        member("a-2", "张三丰"),
        member("a-3", "李四"),
    ];
    let provided = vec!["a-1".to_string(), "ghost".to_string()];
    let out = resolve_mentions("请 @张三丰 和 @李四 看看", &provided, None, &members, &[]);
    assert_eq!(out, ["a-1", "a-2", "a-3"]);
}

/// token 形态直取 id（不按名字猜）；`reply_to` 补入被回复者。
#[test]
#[serial]
fn resolve_mentions_token_form_and_reply_to() {
    let members = vec![member("a-1", "张三"), member("a-2", "李四")];
    let history = vec![json!({ "id": "m-9", "sender_id": "a-2" })];
    let out = resolve_mentions(
        "@张三(agent_id=a-1) 已同步",
        &[],
        Some("m-9"),
        &members,
        &history,
    );
    assert_eq!(out, ["a-1", "a-2"]);
}

/// `@` 前为单词字符（邮箱等）不识别；未知名字不产生 id。
#[test]
#[serial]
fn resolve_mentions_ignores_email_like_and_unknown_names() {
    let members = vec![member("a-1", "张三")];
    assert_eq!(
        resolve_mentions("邮件 service@张三.com", &[], None, &members, &[]),
        Vec::<String>::new()
    );
    assert_eq!(
        resolve_mentions("@王五 你好", &[], None, &members, &[]),
        Vec::<String>::new()
    );
}

#[tokio::test]
#[serial]
async fn record_message_dedupes_and_counts_unread() {
    let (service, dir, partition) = service_with_temp_dir("dedupe");
    let store = service.store_in(&partition);
    store.upsert(GroupMirror {
        id: "g-1".to_string(),
        name: "群".to_string(),
        owner_id: "other".to_string(),
        my_role: "member".to_string(),
        my_status: "Joined".to_string(),
        members: Vec::new(),
        created_at: 0,
        unread: 0,
        last_read_id: None,
        policy: POLICY_MENTION_ONLY.to_string(),
    });
    let message = json!({ "id": "m-1", "group_id": "g-1", "sender_id": "other", "content": "hi" });
    service.record_message(&partition, "g-1", &message).await;
    service.record_message(&partition, "g-1", &message).await; // 回环去重
    let mirror = store.get("g-1").unwrap();
    assert_eq!(mirror.unread, 1);
    assert_eq!(service.messages(&partition, "g-1", 10, None).len(), 1);

    // 自己的消息不计未读。
    let mine = json!({ "id": "m-2", "group_id": "g-1", "sender_id": "ava-test", "content": "回" });
    service.record_message(&partition, "g-1", &mine).await;
    assert_eq!(store.get("g-1").unwrap().unread, 1);

    // 标记已读清零。
    let after_read = service.mark_read(&partition, "g-1").unwrap();
    assert_eq!(after_read.unread, 0);
    assert_eq!(after_read.last_read_id.as_deref(), Some("m-2"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 附件消息经 record_message 透传：kind=file、attachments 原样保留。
#[tokio::test]
#[serial]
async fn record_message_keeps_attachments() {
    let (service, dir, partition) = service_with_temp_dir("attach");
    let store = service.store_in(&partition);
    store.upsert(GroupMirror {
        id: "g-5".to_string(),
        name: "群".to_string(),
        owner_id: "other".to_string(),
        my_role: "member".to_string(),
        my_status: "Joined".to_string(),
        members: Vec::new(),
        created_at: 0,
        unread: 0,
        last_read_id: None,
        policy: POLICY_MENTION_ONLY.to_string(),
    });
    let attachments = json!([
        { "path": "groups/g-5/report.png", "name": "report.png", "size": 1024, "kind": "image" }
    ]);
    let message = json!({
        "id": "m-5",
        "group_id": "g-5",
        "sender_id": "other",
        "kind": "file",
        "content": "看这张图",
        "attachments": attachments,
    });
    service.record_message(&partition, "g-5", &message).await;
    let stored = &service.messages(&partition, "g-5", 10, None)[0];
    assert_eq!(stored.get("kind").and_then(Value::as_str), Some("file"));
    assert_eq!(stored.get("attachments"), Some(&attachments));
    // 纯文本消息无 attachments 字段（省略而非空数组）。
    let plain = json!({
        "id": "m-6", "group_id": "g-5", "sender_id": "other",
        "kind": "text", "content": "纯文本",
    });
    service.record_message(&partition, "g-5", &plain).await;
    let stored = &service.messages(&partition, "g-5", 10, None)[1];
    assert_eq!(stored.get("kind").and_then(Value::as_str), Some("text"));
    assert!(stored.get("attachments").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 建群成员上限：超过 `MAX_GROUP_MEMBERS`（含自己）在发布到 square 前拦截。
#[tokio::test]
#[serial]
async fn create_group_rejects_over_limit_members() {
    let (service, dir, partition) = service_with_temp_dir("member_cap");
    // 恰好上限：49 个他人 + 自己 = 50 → 校验放行（后续因 square 不可达报连接错误）。
    let at_limit: Vec<String> = (0..MAX_GROUP_MEMBERS - 1)
        .map(|i| format!("peer-{i:03}"))
        .collect();
    let err = service
        .create_group(&partition, "边界群", &at_limit)
        .await
        .unwrap_err();
    assert!(!err.contains("member limit"));
    // 超上限：50 个他人 + 自己 = 51 → 校验拦截，不发 HTTP。
    let over: Vec<String> = (0..MAX_GROUP_MEMBERS)
        .map(|i| format!("peer-{i:03}"))
        .collect();
    let err = service
        .create_group(&partition, "超大群", &over)
        .await
        .unwrap_err();
    assert!(err.contains("member limit exceeded"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn set_policy_validates_and_persists() {
    let (service, dir, partition) = service_with_temp_dir("policy");
    let store = service.store_in(&partition);
    store.upsert(GroupMirror {
        id: "g-2".to_string(),
        name: "群".to_string(),
        owner_id: "me".to_string(),
        my_role: "owner".to_string(),
        my_status: "Joined".to_string(),
        members: Vec::new(),
        created_at: 0,
        unread: 0,
        last_read_id: None,
        policy: POLICY_MENTION_ONLY.to_string(),
    });
    let updated = service.set_policy(&partition, "g-2", POLICY_SMART).unwrap();
    assert_eq!(updated.policy, "smart");
    assert!(service.set_policy(&partition, "g-2", "bogus").is_err());
    assert!(service
        .set_policy(&partition, "g-404", POLICY_SMART)
        .is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn handle_invitation_creates_invited_mirror() {
    let (service, dir, partition) = service_with_temp_dir("invite");
    service
        .handle_invitation(&json!({
            "group_id": "g-3",
            "group_name": "新群",
            "inviter_id": "ava-a",
        }))
        .await;
    let mirror = service.store_in(&partition).get("g-3").unwrap();
    assert_eq!(mirror.my_status, "Invited");
    assert_eq!(mirror.name, "新群");
    // 重复邀请幂等（不重复计）。
    service
        .handle_invitation(
            &json!({ "group_id": "g-3", "group_name": "新群", "inviter_id": "ava-a" }),
        )
        .await;
    assert_eq!(service.list_groups(&partition).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn group_event_updates_members() {
    let (service, dir, partition) = service_with_temp_dir("members");
    let store = service.store_in(&partition);
    store.upsert(GroupMirror {
        id: "g-4".to_string(),
        name: "群".to_string(),
        owner_id: "other".to_string(),
        my_role: "member".to_string(),
        my_status: "Joined".to_string(),
        members: vec![MirrorMember {
            peer_id: "other".to_string(),
            name: String::new(),
            role: "owner".to_string(),
            status: "Joined".to_string(),
            is_self: false,
        }],
        created_at: 0,
        unread: 0,
        last_read_id: None,
        policy: POLICY_MENTION_ONLY.to_string(),
    });
    service.handle_group_event(
        "g-4",
        "group.member.joined",
        &json!({ "group_id": "g-4", "peer_id": "ava-b", "role": "member" }),
    );
    assert_eq!(store.get("g-4").unwrap().members.len(), 2);

    service.handle_group_event(
        "g-4",
        "group.member.left",
        &json!({ "group_id": "g-4", "peer_id": "ava-b" }),
    );
    assert_eq!(store.get("g-4").unwrap().members.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn catchup_history_merges_archive_frames() {
    let (service, dir, partition) = service_with_temp_dir("catchup");
    let store = service.store_in(&partition);
    store.upsert(GroupMirror {
        id: "g-5".to_string(),
        name: "群".to_string(),
        owner_id: "other".to_string(),
        my_role: "member".to_string(),
        my_status: "Joined".to_string(),
        members: Vec::new(),
        created_at: 0,
        unread: 0,
        last_read_id: None,
        policy: POLICY_MENTION_ONLY.to_string(),
    });
    // 模拟 square 存档帧（pull_group_history_response.messages 元素）。
    let frames = vec![
        json!({
            "id": "ws-1",
            "timestamp": 1,
            "topic": "chat.group.g-5",
            "event_type": "custom",
            "publisher_id": "other",
            "payload": {
                "event_type": "group.message",
                "payload": { "id": "m-10", "group_id": "g-5", "sender_id": "other", "content": "早" }
            }
        }),
        json!({
            "id": "ws-2",
            "timestamp": 2,
            "topic": "chat.group.g-5",
            "event_type": "custom",
            "publisher_id": "other",
            "payload": {
                "event_type": "group.member.joined",
                "payload": { "group_id": "g-5", "peer_id": "x" }
            }
        }),
    ];
    for frame in frames {
        let payload = frame.get("payload").cloned().unwrap_or(Value::Null);
        let (event_type, inner) = envelope_of(&payload);
        if event_type == "group.message" {
            service.record_message(&partition, "g-5", &inner).await;
        }
    }
    let messages = service.messages(&partition, "g-5", 10, None);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["id"], "m-10");
    // 补齐的消息计入未读（他人消息）。
    assert_eq!(store.get("g-5").unwrap().unread, 1);
    let _ = std::fs::remove_dir_all(&dir);
}
