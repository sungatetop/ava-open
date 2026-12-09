//! `group_store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::transcript::UserPartition;
use serde_json::json;
use serial_test::serial;

fn temp_store(name: &str) -> (GroupStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!("ava_group_store_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    (GroupStore::open(&dir), dir)
}

fn mirror(id: &str) -> GroupMirror {
    GroupMirror {
        id: id.to_string(),
        name: "测试群".to_string(),
        owner_id: "me".to_string(),
        my_role: "owner".to_string(),
        my_status: "Joined".to_string(),
        members: vec![MirrorMember {
            peer_id: "me".to_string(),
            name: "我的实例".to_string(),
            role: "owner".to_string(),
            status: "Joined".to_string(),
            is_self: true,
        }],
        created_at: 100,
        unread: 0,
        last_read_id: None,
        policy: default_policy(),
    }
}

#[test]
#[serial]
fn upsert_get_remove_roundtrip() {
    let (store, dir) = temp_store("roundtrip");
    store.upsert(mirror("g-1"));
    assert_eq!(store.get("g-1"), Some(mirror("g-1")));
    // 重开（模拟重启）后仍可读。
    let reopened = GroupStore::open(&dir);
    assert_eq!(reopened.get("g-1"), Some(mirror("g-1")));

    reopened.update("g-1", |g| {
        g.unread = 3;
        g.my_status = "Invited".to_string();
    });
    let updated = reopened.get("g-1").unwrap();
    assert_eq!(updated.unread, 3);
    assert_eq!(updated.my_status, "Invited");

    reopened.remove("g-1");
    assert!(reopened.get("g-1").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn session_binding_reverse_lookup_roundtrip() {
    let (store, dir) = temp_store("binding");
    store.upsert(mirror("g-1"));
    store.upsert(mirror("g-2"));
    store.set_session_binding("g-2", "sess-2");
    // 命中绑定；未绑定群与会话均返回 None。
    assert_eq!(store.group_id_for_session("sess-2").as_deref(), Some("g-2"));
    assert_eq!(store.group_id_for_session("sess-1"), None);
    assert_eq!(store.group_id_for_session("sess-none"), None);
    // 重开（模拟重启）后反查依旧（绑定随镜像落盘）。
    let reopened = GroupStore::open(&dir);
    assert_eq!(
        reopened.group_id_for_session("sess-2").as_deref(),
        Some("g-2")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn messages_append_read_dedupe_and_before() {
    let (store, dir) = temp_store("messages");
    let ids = ["m-1", "m-2", "m-3"];
    for id in ids {
        store.append_message("g-9", &json!({ "id": id, "content": id }));
    }
    let all = store.read_messages("g-9", 100, None);
    assert_eq!(all.len(), 3);
    assert_eq!(all[0]["id"], "m-1");

    // before 截断 + limit 取末尾。
    let before = store.read_messages("g-9", 100, Some("m-3"));
    assert_eq!(before.len(), 2);
    let tail = store.read_messages("g-9", 2, None);
    assert_eq!(tail[0]["id"], "m-2");

    let seen = store.message_ids("g-9");
    assert_eq!(seen.len(), 3);

    store.remove("g-9");
    assert!(store.read_messages("g-9", 10, None).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn from_square_group_extracts_my_membership() {
    let group = json!({
        "id": "g-2",
        "name": "评审群",
        "owner_id": "ava-a",
        "created_at": 42,
        "members": [
            { "peer_id": "ava-a", "name": "A", "role": "owner", "status": "Joined" },
            { "peer_id": "ava-b", "name": "B", "role": "member", "status": "Invited" }
        ]
    });
    let mine = GroupMirror::from_square_group(&group, "ava-b").unwrap();
    assert_eq!(mine.id, "g-2");
    assert_eq!(mine.my_status, "Invited");
    assert_eq!(mine.my_role, "member");
    assert_eq!(mine.members.len(), 2);
    assert_eq!(mine.policy, "mention_only");

    // 非成员视角回退 Invited。
    let outsider = GroupMirror::from_square_group(&group, "ava-x").unwrap();
    assert_eq!(outsider.my_status, "Invited");
}

#[test]
#[serial]
fn messages_path_neutralizes_path_escape() {
    let (store, dir) = temp_store("escape");
    let path = store.messages_path("../evil");
    // 分隔符被替换为下划线，路径不逃逸出 groups 目录。
    assert!(path.starts_with(dir.as_path()));
    let nested = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    assert_eq!(nested, Some(".._evil"));
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("messages.jsonl")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 群镜像按用户分区隔离：A/B 各自 `open(p.root())` 写入互不可见，
/// 落盘分别位于 `<分区根>/groups/`，公共根不产生 `groups/` 目录。
#[test]
#[serial]
fn stores_isolated_between_user_partitions() {
    let root = std::env::temp_dir().join(format!("ava_group_partition_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let part_a = UserPartition::for_user(&root, "uid-a").unwrap();
    let part_b = UserPartition::for_user(&root, "uid-b").unwrap();
    let a = GroupStore::open(part_a.root());
    let b = GroupStore::open(part_b.root());
    a.upsert(mirror("g-a"));
    b.upsert(mirror("g-b"));

    assert_eq!(a.list(), vec![mirror("g-a")]);
    assert_eq!(b.list(), vec![mirror("g-b")]);
    assert!(a.get("g-b").is_none());
    assert!(b.get("g-a").is_none());

    // 落盘隔离：各自分区 groups/ 有索引，公共根无 groups 目录。
    assert!(part_a.groups().join("index.json").is_file());
    assert!(part_b.groups().join("index.json").is_file());
    assert!(!root.join("groups").exists());
    let _ = std::fs::remove_dir_all(&root);
}
