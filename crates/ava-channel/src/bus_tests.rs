//! `bus` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::model::{ChannelKind, ChannelSender, ConversationKind, InboundMessage};

#[tokio::test]
async fn publish_then_receive_inbound() {
    let bus = ChannelBus::new();
    let mut rx = bus.take_receiver().unwrap();
    bus.publish_inbound(InboundMessage::new(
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
    ));
    match rx.recv().await {
        Some(ChannelEvent::Inbound(msg)) => assert_eq!(msg.external_message_id, "om_1"),
        other => panic!("expected inbound, got {:?}", other.is_some()),
    }
}
