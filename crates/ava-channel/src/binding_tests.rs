//! `binding` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn binding_roundtrip_persists() {
    let dir = std::env::temp_dir().join(format!("ava_binding_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bindings.json");
    let mut b = SessionBinding::load(&path);
    b.bind("feishu:default:oc_1", "sess_1");
    b.bind("wechat:default:wxid_u1", "sess_2");
    assert_eq!(b.get("feishu:default:oc_1"), Some("sess_1"));

    // 反查：会话 ID → 外部会话键。
    assert_eq!(b.key_for_session("sess_1"), Some("feishu:default:oc_1"));
    assert_eq!(b.key_for_session("sess_none"), None);

    // 重新加载验证持久化。
    let b2 = SessionBinding::load(&path);
    assert_eq!(b2.get("wechat:default:wxid_u1"), Some("sess_2"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn allowlist_empty_allows_all() {
    assert!(is_allowed("u1", &[]));
    assert!(!is_allowed("u1", &["u2".to_string()]));
    assert!(is_allowed("u1", &["u1".to_string(), "u2".to_string()]));
}

#[test]
fn group_requires_mention_or_prefix() {
    // 单聊总是处理。
    assert_eq!(
        should_process_in_group(false, "hello", &[], true, None),
        FilterDecision::Process
    );
    // 群聊 + 未提及 → 忽略。
    assert_eq!(
        should_process_in_group(true, "hello", &[], true, None),
        FilterDecision::Ignore
    );
    // 群聊 + @机器人 → 处理。
    assert_eq!(
        should_process_in_group(true, "@bot hello", &["@bot".to_string()], true, None),
        FilterDecision::Process
    );
    // 群聊 + 指令前缀 → 处理。
    assert_eq!(
        should_process_in_group(true, "!hello", &[], true, Some("!")),
        FilterDecision::Process
    );
    // require_mention 关闭 → 恒处理。
    assert_eq!(
        should_process_in_group(true, "hello", &[], false, None),
        FilterDecision::Process
    );
}

#[test]
fn extract_feishu_mentions() {
    let raw = json!({
        "event": {
            "message": {
                "mentions": [
                    { "key": "@_user_1", "name": "bot" },
                    { "key": "@_user_2", "name": "bot2" }
                ]
            }
        }
    });
    let mentions = extract_bot_mentions("feishu", &raw);
    assert!(mentions.contains(&"@_user_1".to_string()));
    assert!(mentions.contains(&"bot".to_string()));
}

#[test]
fn parse_plain_command() {
    assert_eq!(
        parse_command("/new"),
        Some(ChannelCommand { name: "new".into(), args: String::new() })
    );
    assert_eq!(
        parse_command("  /New   hello world  "),
        Some(ChannelCommand { name: "new".into(), args: "hello world".into() })
    );
}

#[test]
fn parse_strips_bot_suffix() {
    assert_eq!(
        parse_command("/new@bot"),
        Some(ChannelCommand { name: "new".into(), args: String::new() })
    );
    assert_eq!(
        parse_command("/help@Ava_bot  x"),
        Some(ChannelCommand { name: "help".into(), args: "x".into() })
    );
}

#[test]
fn parse_non_command_returns_none() {
    assert_eq!(parse_command("hello"), None);
    assert_eq!(parse_command("/"), None);
    assert_eq!(parse_command("/ @bot"), None);
}

#[test]
fn strip_leading_mention_enables_command_parse() {
    let mentions = vec!["@_user_1".to_string(), "Ava".to_string()];
    // 飞书群聊正文：占位符 + 命令。
    assert_eq!(strip_leading_mentions("@_user_1 /new", &mentions), "/new");
    // 多个连续占位符提及 + 前导空白。
    let two = vec!["@_user_1".to_string(), "@_user_2".to_string()];
    assert_eq!(
        strip_leading_mentions("  @_user_1 @_user_2 /help", &two),
        "/help"
    );
    // 姓名映射（非 @ 开头）不剥离，避免误伤普通正文。
    assert_eq!(strip_leading_mentions("Ava /new", &mentions), "Ava /new");
    // 提及后无空白不剥离（防 `@_user_1` 误吞 `@_user_10` 前缀）。
    assert_eq!(
        strip_leading_mentions("@_user_10 /new", &mentions),
        "@_user_10 /new"
    );
    // 非提及开头原文返回；纯提及剥为空串。
    assert_eq!(strip_leading_mentions("hello /new", &mentions), "hello /new");
    assert_eq!(strip_leading_mentions("@_user_1", &mentions), "");
}

#[test]
fn normalize_keeps_args_and_lowercases() {
    assert_eq!(normalize_command_text("/New"), "/new");
    assert_eq!(normalize_command_text("/help@bot  see"), "/help see");
    assert_eq!(normalize_command_text("日常文本 /mixed"), "日常文本 /mixed");
}
