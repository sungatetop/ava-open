//! 消息通知中心（P4 服务端）：square `notify.user.*` 订阅维护与 `/ws/events` 转发。
//!
//! ava-app 不直连 ava_square：square 经 WS 总线向 `notify.user.{square_user_id}`
//! topic 推送 `notification.created` / `notification.revoked` 帧（设计 §5.2），
//! 本模块把帧转成 ava-server `/ws/events` 事件（`type` = event_type，payload
//! 原样透传）下发给前端；订阅期望集随登录身份增删（企业会话建立 → 订阅，
//! 登出 / 切换账号 → 移除），断线重连由 [`crate::square_bus`] 的 desired
//! 机制自动恢复。HTTP 拉取链路见 `crate::routes::notifications` 代理端点。

use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::auth::{AuthService, UserPublic, UserStatus};
use crate::square_bus::{BusEvent, SquareBusClient};

/// square 用户通知 topic 前缀（后接 square_user_id）。
pub const NOTIFY_USER_TOPIC_PREFIX: &str = "notify.user.";

/// 用户通知 topic（square 通知中心对该用户的独占投递通道）。
pub fn notify_user_topic(square_user_id: &str) -> String {
    format!("{NOTIFY_USER_TOPIC_PREFIX}{square_user_id}")
}

/// topic 是否为用户通知 topic；是则返回其中的 square_user_id。
pub fn notify_user_id_of(topic: &str) -> Option<&str> {
    topic
        .strip_prefix(NOTIFY_USER_TOPIC_PREFIX)
        .filter(|id| !id.is_empty())
}

/// 事件是否为需转发前端的通知事件（square 通知中心契约，设计 §5.2）。
fn is_notification_event(event_type: &str) -> bool {
    matches!(event_type, "notification.created" | "notification.revoked")
}

/// 总线事件 → `/ws/events` 前端事件：仅转发 `notify.user.*` 上的通知事件，
/// payload 原样透传；其余事件返回 `None` 交由群聊等既有消费者处理。
fn to_frontend_event(event: &BusEvent) -> Option<Value> {
    notify_user_id_of(&event.topic)?;
    if !is_notification_event(&event.event_type) {
        return None;
    }
    Some(json!({
        "type": event.event_type,
        "payload": event.payload,
    }))
}

/// 启动总线事件转发：square `notify.user.*` 通知帧 → `/ws/events`。
///
/// 前端事件流复用渠道全局事件广播（`/ws/events` 常驻订阅；无订阅者时 send
/// Err 属正常，与群聊事件同一约定）。总线事件是 broadcast 多播，独立订阅
/// 不影响群聊服务的既有消费。
pub fn spawn_forwarder(bus: &SquareBusClient, frontend_tx: broadcast::Sender<Value>) {
    let mut events = bus.subscribe_events();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Some(front) = to_frontend_event(&event) {
                        let _ = frontend_tx.send(front);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(skipped = n, "notification bus events lagged");
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}

/// 登录身份 → `notify.user.{uid}` 订阅维护。
///
/// 活跃身份为企业影子用户（`external_source == "square"`，id 即 square 用户 id）
/// 时订阅其通知 topic；登出 / 本地账号 / 切换账号时移除旧 topic。watch 初值
/// 覆盖重启恢复的会话；订阅与退订记入总线期望集（desired），离线时也生效、
/// 重连后自动补订。仅 square 启用（群聊服务装配）时由 main 调用。
pub fn spawn_topic_watcher(auth: Arc<AuthService>, bus: SquareBusClient) {
    let mut identity = auth.subscribe_identity();
    tokio::spawn(async move {
        let mut current: Option<String> = None;
        loop {
            // 解引用克隆出 owned 值：Ref::clone 仍是借用守卫，跨 await 持有会死锁。
            let active = (*identity.borrow_and_update()).clone();
            let wanted = square_user_id(&auth, active.as_ref());
            if wanted != current {
                if let Some(prev) = current.take() {
                    if let Err(e) = bus.unsubscribe(vec![notify_user_topic(&prev)]).await {
                        tracing::warn!(topic_user = %prev, error = %e, "notify topic unsubscribe failed");
                    }
                }
                if let Some(user_id) = wanted.as_ref() {
                    if let Err(e) = bus.subscribe(vec![notify_user_topic(user_id)]).await {
                        tracing::warn!(topic_user = %user_id, error = %e, "notify topic subscribe failed");
                    } else {
                        tracing::info!(topic_user = %user_id, "notify topic subscribed");
                    }
                }
                current = wanted;
            }
            if identity.changed().await.is_err() {
                return;
            }
        }
    });
}

/// 活跃登录身份对应的 square 用户 id（企业影子用户；本地账号 / 未登录 → `None`）。
fn square_user_id(auth: &AuthService, active: Option<&UserPublic>) -> Option<String> {
    let id = &active?.id;
    auth.list_users()
        .into_iter()
        .find(|user| &user.id == id)
        .filter(|user| {
            user.external_source.as_deref() == Some("square") && user.status == UserStatus::Active
        })
        .map(|user| user.id)
}

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod tests;
