//! `notification` — 通知聚合器（设计 §5.5 注意力预算的 M1 子集）。
//!
//! 聚合裁决：同一事件类（payload `type`，如 `butler_notice` 系统通报）在聚合
//! 窗口（默认 30min）内的后续通知合并抑制——首条立即广播，窗口到期后 flush
//! 一条合并摘要（以 `butler_notice` 进信箱，系统通报通道）。目标是防管家连续
//! 消费结算信件时对用户刷屏。
//!
//! **聚合只服务「主动打扰」，不服务「对话应答」**：`butler_conversation`（管家
//! 对用户提问的回复）在 [`Notifier::deliver`] 入口短路直发，逐条实时投递对话流
//! ——聊天语义下一问一答必须逐条可见，聚合会把窗口内第 2 条起的回复吞掉。
//!
//! M2 全量（§5.5 裁决：quiet hours 降级 / 晨报素材 / 通知中心
//! 多桶形态）在此结构上扩展；L4 升级通知不走本聚合器（升级必达，§4.6）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::utils::now_str;

/// 聚合窗口（缺省 30min，测试可注入短窗口）。
pub(crate) const DEFAULT_WINDOW_SECS: u64 = 30 * 60;

/// 对话流事件类：管家对用户提问的回复，永不参与聚合（逐条直发）。
pub(crate) const CONVERSATION_EVENT: &str = "butler_conversation";

/// 聚合桶（窗口内待 flush 的合并状态）。
struct Bucket {
    /// 首条通知的标题与级别（flush 摘要的模板素材）。
    first_title: String,
    first_level: String,
    /// 窗口内被合并抑制的后续通知标题。
    merged_titles: Vec<String>,
}

/// L2/L3 通知聚合器：对话流实时投递的前置过滤器。
pub struct Notifier {
    event_sender: broadcast::Sender<Value>,
    window: Duration,
    /// 待 flush 桶（key = 事件类）。std 锁：deliver 在同步工具上下文调用；
    /// Arc 包装：flush 任务跨 'static 持有同一把桶锁。
    buckets: Arc<Mutex<HashMap<String, Bucket>>>,
    /// 信箱落盘目标（座位槽 + 数据根；`None` = 不持久化，测试用）。
    /// flush 合并摘要广播的同时 append 到当前座位分区的 `butler/notices.jsonl`。
    notices_target: Option<(Arc<crate::seat::SeatSlot>, PathBuf)>,
}

impl Notifier {
    pub fn new(event_sender: broadcast::Sender<Value>) -> Self {
        Self::with_window(event_sender, Duration::from_secs(DEFAULT_WINDOW_SECS))
    }

    pub fn with_window(event_sender: broadcast::Sender<Value>, window: Duration) -> Self {
        Self {
            event_sender,
            window,
            buckets: Arc::new(Mutex::new(HashMap::new())),
            notices_target: None,
        }
    }

    /// 开启信箱落盘（main 装配期调用）：合并摘要除广播外追加到当前座位分区的
    /// `butler/notices.jsonl`，信箱历史跨重启可回看。
    pub fn with_notices(mut self, seat: Arc<crate::seat::SeatSlot>, data_dir: PathBuf) -> Self {
        self.notices_target = Some((seat, data_dir));
        self
    }

    /// 聚合裁决：首条立即广播并登记桶；窗口内后续同桶合并（返回 [`Decision::Merged`]，
    /// 不广播）；窗口到期由后台任务 flush 合并摘要。
    pub fn deliver(&self, payload: Value) -> Decision {
        let event_type = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("general")
            .to_string();
        // 对话流回复直接放行（防御性短路）：即便未来有调用点误用本聚合器，也不会
        // 把对话应答并入窗口而吞掉。
        if event_type == CONVERSATION_EVENT {
            self.broadcast(payload);
            return Decision::Delivered;
        }
        let title = payload
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("未命名通知")
            .to_string();
        let level = payload
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("L2")
            .to_string();

        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match buckets.get_mut(&event_type) {
            Some(bucket) => {
                bucket.merged_titles.push(title);
                Decision::Merged
            }
            None => {
                buckets.insert(
                    event_type.clone(),
                    Bucket {
                        first_title: title,
                        first_level: level,
                        merged_titles: Vec::new(),
                    },
                );
                drop(buckets);
                self.broadcast(payload);
                self.spawn_flush(event_type);
                Decision::Delivered
            }
        }
    }

    /// 窗口到期 flush：合并摘要广播（无合并项则静默清桶）+ 信箱落盘。
    fn spawn_flush(&self, event_type: String) {
        let event_sender = self.event_sender.clone();
        let window = self.window;
        let buckets = Arc::clone(&self.buckets);
        let notices_target = self.notices_target.clone();
        tokio::spawn(async move {
            tokio::time::sleep(window).await;
            let Some(bucket) = buckets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&event_type)
            else {
                return;
            };
            if bucket.merged_titles.is_empty() {
                return;
            }
            let count = 1 + bucket.merged_titles.len();
            let summary_title = format!("{} 等 {count} 条更新", bucket.first_title);
            let summary_body = format!(
                "聚合通知（{count} 条）：{}",
                bucket.merged_titles.join("；")
            );
            // 合并摘要 = 系统通报（非管家原话），走 butler_notice 进信箱；
            // 广播同时落盘（notices.jsonl），信箱历史跨重启可回看。
            if let Some((seat, data_dir)) = notices_target.as_ref() {
                let partition = seat.partition_or_public(data_dir);
                super::notices::append_in(
                    &partition,
                    &bucket.first_level,
                    &summary_title,
                    &summary_body,
                    None,
                );
            }
            let summary = json!({
                "type": "butler_notice",
                "level": bucket.first_level,
                "title": summary_title,
                "body": summary_body,
                "session_id": Value::Null,
                "ts": now_str(),
                "aggregated": true,
            });
            let _ = event_sender.send(summary);
        });
    }

    fn broadcast(&self, payload: Value) {
        if let Err(err) = self.event_sender.send(payload) {
            tracing::debug!(error = %err, "事件无订阅者，通知丢弃");
        }
    }

    /// 底层事件广播端（L4 升级直通路径与对话日志实时投影使用）。
    pub fn event_sender(&self) -> broadcast::Sender<Value> {
        self.event_sender.clone()
    }
}

/// 聚合裁决结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 首条通知：已立即广播。
    Delivered,
    /// 窗口内后续通知：已合并进待 flush 桶，未广播。
    Merged,
}

#[cfg(test)]
#[path = "notification_tests.rs"]
mod tests;
