//! `team_session` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_team_session_{name}_{}", std::process::id()));
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).unwrap();
    dir.join("team_sessions.jsonl")
}

#[test]
#[serial]
fn append_and_reload_roundtrip() {
    let path = temp_file("roundtrip");
    let mut s = TeamSession::load_or_create(&path).unwrap();
    s.append_system("团队主题：测试", Some(1)).unwrap();
    s.append_god_input("用户干预", Some(2)).unwrap();
    s.append(TeamSessionEntry::team_action("m1", "成员A", "创建任务").with_turn(Some(2)))
        .unwrap();

    // 重新加载，恢复全部条目。
    let reloaded = TeamSession::load_or_create(&path).unwrap();
    let entries = reloaded.entries();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].kind, "system");
    assert_eq!(entries[0].turn, Some(1));
    assert_eq!(entries[1].kind, "god_input");
    assert_eq!(entries[1].turn, Some(2));
    assert_eq!(entries[2].kind, "team_action");
    assert_eq!(entries[2].member_id.as_deref(), Some("m1"));
    assert_eq!(entries[2].name.as_deref(), Some("成员A"));
    assert_eq!(entries[2].text, "创建任务");
    assert_eq!(entries[2].turn, Some(2));

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
#[serial]
fn load_missing_returns_empty() {
    let path = temp_file("missing");
    let s = TeamSession::load_or_create(&path).unwrap();
    assert!(s.entries().is_empty());
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
#[serial]
fn legacy_transcript_entries_reset_to_empty() {
    // 旧版抄录条目（member_output / tool_step）：serde 容忍未知字段可解析，但
    // 整体重置为空并清空文件——成员产出事实源已迁移至成员 transcript，不迁移。
    let path = temp_file("legacy_reset");
    fs::write(
        &path,
        concat!(
            r#"{"type":"member_output","member_id":"m1","name":"成员A","text":"旧副本","turn":1,"phase":"final","ts":1700000000000}"#,
            "\n",
            r#"{"type":"tool_step","member_id":"m1","name":"成员A","tool_name":"ReadFile","tool_status":"ok","text":"结果","ts":1700000000001}"#,
            "\n",
            r#"{"type":"system","text":"系统提示","ts":1700000000002}"#,
            "\n",
        ),
    )
    .unwrap();
    let s = TeamSession::load_or_create(&path).unwrap();
    assert!(s.entries().is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
#[serial]
fn member_message_roundtrip() {
    let path = temp_file("member_message");
    let mut s = TeamSession::load_or_create(&path).unwrap();
    s.append(TeamSessionEntry::member_message(
        "m1",
        "成员A",
        Some("m2"),
        Some("成员B"),
        "请把数据发我",
    ))
    .unwrap();

    let reloaded = TeamSession::load_or_create(&path).unwrap();
    let entries = reloaded.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, "member_message");
    assert_eq!(entries[0].member_id.as_deref(), Some("m1"));
    assert_eq!(entries[0].name.as_deref(), Some("成员A"));
    assert_eq!(entries[0].target_id.as_deref(), Some("m2"));
    assert_eq!(entries[0].target_name.as_deref(), Some("成员B"));
    assert_eq!(entries[0].text, "请把数据发我");
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
#[serial]
fn legacy_entry_without_target_fields_parses() {
    // 新增 target 字段之前的旧条目（无 target_id/target_name 键）可正常解析
    //（缺省 None），旧 team_sessions.jsonl 保持可读。
    let path = temp_file("legacy_no_target");
    fs::write(
        &path,
        concat!(
            r#"{"type":"team_action","member_id":"m1","name":"成员A","text":"创建任务","ts":1700000000000}"#,
            "\n",
        ),
    )
    .unwrap();
    let s = TeamSession::load_or_create(&path).unwrap();
    let entries = s.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, "team_action");
    assert_eq!(entries[0].target_id, None);
    assert_eq!(entries[0].target_name, None);
    let _ = fs::remove_dir_all(path.parent().unwrap());
}
