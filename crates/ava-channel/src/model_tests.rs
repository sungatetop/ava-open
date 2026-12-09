//! `model` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn dedupe_key_uses_channel_and_message_id() {
    let msg = InboundMessage::new(
        ChannelKind::new(ChannelKind::FEISHU),
        "default",
        "om_1",
        "oc_1",
        ConversationKind::Group,
        ChannelSender {
            id: "ou_1".into(),
            display_name: None,
            tenant_id: None,
            raw: None,
        },
        "hello",
        serde_json::json!({}),
    );
    assert_eq!(msg.dedupe_key(), "feishu:default:om_1");
    assert_eq!(msg.conversation_key().as_session_key(), "feishu:default:oc_1");
}

#[test]
fn capabilities_presets_match_platforms() {
    let wechat = ChannelCapabilities::wechat();
    assert!(wechat.supports_typing && !wechat.supports_card);
    assert_eq!(wechat.max_text_length, Some(4_000));

    let dingtalk = ChannelCapabilities::dingtalk();
    assert!(dingtalk.supports_card && dingtalk.supports_card_update);
    assert!(dingtalk.supports_group_members);
    assert_eq!(dingtalk.max_text_length, Some(20_000));

    let feishu = ChannelCapabilities::feishu();
    assert!(feishu.supports_topic && feishu.supports_group_bots);
    assert_eq!(feishu.max_text_length, Some(150_000));
}
