//! 队列条目 journal（D2 持久化，对齐 dsh queue 日志事件机制）。
//!
//! 排队条目的每次状态迁移都成对记录为 notice item（payload-in-text 先例，
//! 同 [`super::super::sessions::mode_sync`]）：transcript 落盘（进程重启后
//! 队列重建的唯一事实源）+ `SessionEvent` 广播（广播由调用方负责，本模块只
//! 管落盘）。四种 kind（notice `subtype` 同源）：
//!
//! | subtype                    | 载荷                                              |
//! |----------------------------|---------------------------------------------------|
//! | `input_queued`             | `{id, channel, content}`（channel = steering / follow_up） |
//! | `input_injected`           | `{id}`                                            |
//! | `input_queued_updated`     | `{id, content}`                                   |
//! | `input_queued_cancelled`   | `{id}`                                            |
//! | `input_queued_promoted`    | `{id}`（follow_up → steering 通道提升）           |
//!
//! 重启恢复 = 正序重放全部 journal 记录（[`rebuild_queue`]）：queued 入表、
//! updated 改内容、injected / cancelled 移除，剩余条目即当前队列。通知类
//! follow-up（`<task-notification>` 等）不入 journal，天然不参与重放。

use ava_harness::transcript::TranscriptItem;

use crate::bridges::transcript::TranscriptBridge;
use crate::steering::{PendingMessage, QueueEntry, SteeringQueue};

/// 入队（notice `subtype`，journal 载荷首键同名）。
pub const QUEUED_KIND: &str = "input_queued";
/// 注入（配对移除）。
pub const INJECTED_KIND: &str = "input_injected";
/// 内容编辑（保持顺序）。
pub const UPDATED_KIND: &str = "input_queued_updated";
/// 撤回（配对移除）。
pub const CANCELLED_KIND: &str = "input_queued_cancelled";
/// 通道提升（follow_up → steering，仅条目通道变更）。
pub const PROMOTED_KIND: &str = "input_queued_promoted";

/// 条目通道（决定恢复去向：steering 轮内注入 / follow_up 停止前续跑）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueChannel {
    Steering,
    FollowUp,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct QueuedPayload {
    id: String,
    channel: QueueChannel,
    content: Vec<ava_providers::InputContentBlock>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct UpdatedPayload {
    id: String,
    content: Vec<ava_providers::InputContentBlock>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct IdPayload {
    id: String,
}

/// 落盘一条 journal 记录（notice item；失败仅告警——journal 缺失导致该条目
/// 重启后不恢复，不阻塞在线路径）。
fn record(bridge: &TranscriptBridge, kind: &str, payload: serde_json::Value) {
    bridge.append_audit(kind, &payload.to_string());
}

/// 记录入队（`InputQueued` 落盘点：run 宿主 busy 分支自动路由 follow-up 通道）。
pub fn record_queued(
    bridge: &TranscriptBridge,
    id: &str,
    channel: QueueChannel,
    message: &PendingMessage,
) {
    record(
        bridge,
        QUEUED_KIND,
        serde_json::to_value(QueuedPayload {
            id: id.to_string(),
            channel,
            content: message.content.clone(),
        })
        .unwrap_or(serde_json::Value::Null),
    );
}

/// 记录注入（sink 消费 `UserMessage::queue_id` 时配对落盘）。
pub fn record_injected(bridge: &TranscriptBridge, id: &str) {
    record(
        bridge,
        INJECTED_KIND,
        serde_json::to_value(IdPayload { id: id.to_string() }).unwrap_or(serde_json::Value::Null),
    );
}

/// 记录编辑（cancel/edit 路由成功后落盘）。
pub fn record_updated(bridge: &TranscriptBridge, id: &str, message: &PendingMessage) {
    record(
        bridge,
        UPDATED_KIND,
        serde_json::to_value(UpdatedPayload {
            id: id.to_string(),
            content: message.content.clone(),
        })
        .unwrap_or(serde_json::Value::Null),
    );
}

/// 记录撤回（cancel 路由成功后落盘）。
pub fn record_cancelled(bridge: &TranscriptBridge, id: &str) {
    record(
        bridge,
        CANCELLED_KIND,
        serde_json::to_value(IdPayload { id: id.to_string() }).unwrap_or(serde_json::Value::Null),
    );
}

/// 记录通道提升（follow_up → steering；promote 路由成功后落盘）。
pub fn record_promoted(bridge: &TranscriptBridge, id: &str) {
    record(
        bridge,
        PROMOTED_KIND,
        serde_json::to_value(IdPayload { id: id.to_string() }).unwrap_or(serde_json::Value::Null),
    );
}

/// 从 transcript items 正序重放 journal，重建当前队列（会话装载恢复路径）。
/// 非法载荷跳过（损坏记录不影响其余条目）；未知 subtype 忽略。
pub fn rebuild_queue(items: &[TranscriptItem]) -> SteeringQueue {
    let mut steering: Vec<QueueEntry> = Vec::new();
    let mut follow_up: Vec<QueueEntry> = Vec::new();
    for item in items {
        if item.item_type != "notice" {
            continue;
        }
        let Some(subtype) = item.subtype.as_deref() else {
            continue;
        };
        let Some(text) = notice_text(item) else {
            continue;
        };
        match subtype {
            QUEUED_KIND => {
                let Some(parsed) = serde_json::from_str::<RebuildQueued>(&text).ok() else {
                    continue;
                };
                let entry = QueueEntry {
                    id: parsed.id,
                    message: PendingMessage {
                        content: parsed.content,
                        meta: false,
                    },
                    // journal 重建的条目必有 queued 记录：重启恢复后消费仍需
                    // 回写 injected 配对与注入溯源。
                    journaled: true,
                };
                match parsed.channel {
                    QueueChannel::Steering => steering.push(entry),
                    QueueChannel::FollowUp => follow_up.push(entry),
                }
            }
            UPDATED_KIND => {
                let Ok(parsed) = serde_json::from_str::<RebuildUpdated>(&text) else {
                    continue;
                };
                if let Some(entry) = steering.iter_mut().find(|e| e.id == parsed.id) {
                    entry.message.content = parsed.content;
                } else if let Some(entry) = follow_up.iter_mut().find(|e| e.id == parsed.id) {
                    entry.message.content = parsed.content;
                }
            }
            INJECTED_KIND | CANCELLED_KIND => {
                let payload: RebuildId = match serde_json::from_str(&text) {
                    Ok(parsed) => parsed,
                    Err(_) => continue,
                };
                steering.retain(|e| e.id != payload.id);
                follow_up.retain(|e| e.id != payload.id);
            }
            PROMOTED_KIND => {
                let payload: RebuildId = match serde_json::from_str(&text) {
                    Ok(parsed) => parsed,
                    Err(_) => continue,
                };
                if let Some(pos) = follow_up.iter().position(|e| e.id == payload.id) {
                    let entry = follow_up.remove(pos);
                    steering.push(entry);
                }
            }
            _ => {}
        }
    }
    SteeringQueue::from_entries(steering, follow_up)
}

#[derive(serde::Deserialize)]
struct RebuildQueued {
    id: String,
    channel: QueueChannel,
    content: Vec<ava_providers::InputContentBlock>,
}

#[derive(serde::Deserialize)]
struct RebuildUpdated {
    id: String,
    content: Vec<ava_providers::InputContentBlock>,
}

#[derive(serde::Deserialize)]
struct RebuildId {
    id: String,
}

/// notice item 正文文本（单 Text 块；缺块 / 非文本视为损坏记录）。
fn notice_text(item: &TranscriptItem) -> Option<String> {
    let content = &item.message.as_ref()?.content;
    content.iter().find_map(|block| match block {
        ava_harness::transcript::TranscriptBlock::Text { text } => Some(text.clone()),
        _ => None,
    })
}

#[cfg(test)]
#[path = "queue_journal_tests.rs"]
mod tests;
