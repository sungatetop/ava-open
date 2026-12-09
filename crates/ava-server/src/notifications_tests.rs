//! `notifications` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn bus_event(topic: &str, event_type: &str, payload: Value) -> BusEvent {
    BusEvent {
        topic: topic.to_string(),
        event_type: event_type.to_string(),
        publisher_id: "system".to_string(),
        timestamp: 1_762_300_000,
        payload,
    }
}

#[test]
fn notify_user_topic_roundtrip() {
    let topic = notify_user_topic("u-123");
    assert_eq!(topic, "notify.user.u-123");
    assert_eq!(notify_user_id_of(&topic), Some("u-123"));
}

#[test]
fn notify_user_id_of_rejects_other_topics() {
    assert_eq!(notify_user_id_of("chat.group.g1"), None);
    assert_eq!(notify_user_id_of("chat.message.me"), None);
    assert_eq!(notify_user_id_of("notify.user."), None);
    assert_eq!(notify_user_id_of("notify.other.u1"), None);
}

#[test]
fn to_frontend_event_forwards_created_with_payload_passthrough() {
    let event = bus_event(
        &notify_user_topic("u-1"),
        "notification.created",
        serde_json::json!({ "notification_id": "n-1", "title": "系统维护通知" }),
    );
    assert_eq!(
        to_frontend_event(&event),
        Some(serde_json::json!({
            "type": "notification.created",
            "payload": { "notification_id": "n-1", "title": "系统维护通知" },
        }))
    );
}

#[test]
fn to_frontend_event_forwards_revoked() {
    let event = bus_event(
        &notify_user_topic("u-1"),
        "notification.revoked",
        serde_json::json!({ "notification_id": "n-1" }),
    );
    assert_eq!(
        to_frontend_event(&event),
        Some(serde_json::json!({
            "type": "notification.revoked",
            "payload": { "notification_id": "n-1" },
        }))
    );
}

#[test]
fn to_frontend_event_ignores_other_topics_and_event_types() {
    let chat = bus_event("chat.group.g1", "group.message", serde_json::json!({}));
    assert_eq!(to_frontend_event(&chat), None);

    let unknown_event = bus_event(
        &notify_user_topic("u-1"),
        "notification.read",
        serde_json::json!({}),
    );
    assert_eq!(to_frontend_event(&unknown_event), None);
}
