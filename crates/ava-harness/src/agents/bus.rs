//! 消息总线 — 多智能体协作的通信层。
//!
//! 智能体（以及智能体↔用户）通过**命名邮箱**交换消息，而非直接共享上下文。
//! 支持路由（会话覆盖 > 智能体默认 > 全局默认）与消息关联（id token 解析）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// 消息类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    Message,
    Question,
    Approval,
    Notification,
}

/// 邮箱消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: InboxKind,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
}

/// 命名邮箱。
#[derive(Debug, Clone, Default)]
pub struct Inbox {
    items: Vec<InboxItem>,
}

/// 消息总线（进程内纯内存实现；预留持久化）。
#[derive(Clone)]
pub struct MessageBus {
    inboxes: Arc<Mutex<HashMap<String, Inbox>>>,
    seq: Arc<Mutex<u64>>,
    default_inbox: String,
    persona_default: Arc<Mutex<HashMap<String, String>>>,
    session_override: Arc<Mutex<HashMap<String, String>>>,
    /// 活动总线：任意消息入队时 `send`，供常驻智能体事件驱动唤醒。
    activity_tx: Arc<watch::Sender<()>>,
}

impl Default for MessageBus {
    fn default() -> Self {
        Self::new()
    }
}

impl MessageBus {
    pub fn new() -> Self {
        let (activity_tx, _) = watch::channel(());
        Self {
            inboxes: Arc::new(Mutex::new(HashMap::new())),
            seq: Arc::new(Mutex::new(0)),
            default_inbox: "default".to_string(),
            persona_default: Arc::new(Mutex::new(HashMap::new())),
            session_override: Arc::new(Mutex::new(HashMap::new())),
            activity_tx: Arc::new(activity_tx),
        }
    }

    /// 路由解析：会话覆盖 > 智能体默认 > 全局默认。
    pub fn route_for(&self, session_id: Option<&str>, agent_type: Option<&str>) -> String {
        if let Some(sid) = session_id {
            if let Some(name) = self.session_override.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(sid) {
                return name.clone();
            }
        }
        if let Some(agent) = agent_type {
            if let Some(name) = self.persona_default.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(agent) {
                return name.clone();
            }
        }
        self.default_inbox.clone()
    }

    /// 设置会话路由覆盖。
    pub fn set_session_override(&self, session_id: &str, inbox_name: &str) {
        self.session_override.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(session_id.to_string(), inbox_name.to_string());
    }

    /// 设置智能体默认路由。
    pub fn set_persona_default(&self, agent_type: &str, inbox_name: &str) {
        self.persona_default.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(agent_type.to_string(), inbox_name.to_string());
    }

    /// 发送消息到某邮箱。
    pub fn send(&self, to: &str, kind: InboxKind, from: &str, title: &str, body: &str) -> String {
        let mut seq = self.seq.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *seq += 1;
        let id = format!("mb-{seq}");
        let item = InboxItem {
            id: id.clone(),
            from: from.to_string(),
            to: to.to_string(),
            kind,
            title: title.to_string(),
            body: body.to_string(),
            resolution: None,
        };
        let mut inboxes = self.inboxes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let inbox = inboxes.entry(to.to_string()).or_default();
        inbox.items.push(item);
        let _ = self.activity_tx.send(());
        id
    }

    /// 活动总线接收器：`changed().await` 在任意消息入队时返回（供常驻智能体唤醒）。
    pub fn activity(&self) -> watch::Receiver<()> {
        self.activity_tx.subscribe()
    }

    /// 轮询某智能体的待处理消息（返回未解析项，保留在邮箱中以便后续 resolve）。
    pub fn poll(&self, agent_id: &str) -> Vec<InboxItem> {
        let inboxes = self.inboxes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match inboxes.get(agent_id) {
            Some(inbox) => inbox.items.iter().filter(|i| i.resolution.is_none()).cloned().collect(),
            None => Vec::new(),
        }
    }

    /// 查看某智能体是否有未读（未解析）消息。
    pub fn has_pending(&self, agent_id: &str) -> bool {
        self.inboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(agent_id)
            .map(|i| i.items.iter().any(|it| it.resolution.is_none()))
            .unwrap_or(false)
    }

    /// 解析消息（按 id 设置 resolution）。
    pub fn resolve(&self, item_id: &str, resolution: &str) -> bool {
        let mut inboxes = self.inboxes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for inbox in inboxes.values_mut() {
            for item in inbox.items.iter_mut() {
                if item.id == item_id {
                    item.resolution = Some(resolution.to_string());
                    return true;
                }
            }
        }
        false
    }
}

/// 生成内嵌消息 id 的 token（`[ava:<id>]`）。
pub fn id_token(item_id: &str) -> String {
    format!("[ava:{item_id}]")
}