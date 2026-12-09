//! `im_inbound` — ImInboundSource（设计 §5.4 P2 事件源）：订阅渠道入站广播
//! （[`crate::channels::ChannelService::subscribe_im_inbound`]），15s 防抖窗口
//! 内聚合为一条「[IM 来信]」简报投递 butler（`send_delegated`）。
//!
//! 姿态对齐 B7：fire-and-forget，广播 Lagged / 投递失败不重试（心跳补偿）。
//! 但ler 收到简报后自主判断：仅向用户转述（send_message_to_user）/ 派发处理 /
//! 静默——不直接代答渠道会话（渠道对话仍由既有会话绑定链路处理）。

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;

use crate::seat::SeatOwner;
use crate::sessions::SessionService;

/// 防抖聚合窗口（IM 消息常成串到达，窗口内合并为一条简报）。
pub(crate) const DEBOUNCE_WINDOW: Duration = Duration::from_secs(15);
/// 简报列出的消息上限（超出汇总计数）。
const MAX_LISTED: usize = 5;
/// 单条消息正文截断（字符）。
const CONTENT_MAX_CHARS: usize = 80;

/// 启动 ImInboundSource（main 装配期调用）。座位分区显式传入（P5）。
pub fn spawn(
    svc: Arc<SessionService>,
    butler_session_id: String,
    rx: broadcast::Receiver<ava_channel::model::InboundMessage>,
    seat: Arc<SeatOwner>,
) {
    tokio::spawn(async move {
        inbound_loop(svc, butler_session_id, seat, rx).await;
    });
}

/// 消费循环：入站消息 → 防抖窗口聚合 → kill switch 门禁 → 投递。
async fn inbound_loop(
    svc: Arc<SessionService>,
    butler_session_id: String,
    seat: Arc<SeatOwner>,
    mut rx: broadcast::Receiver<ava_channel::model::InboundMessage>,
) {
    let partition = Arc::new(seat.partition().clone());
    loop {
        // 座位失效（切号/登出）：旧座位的后台循环退出。
        if !seat.is_active() {
            tracing::info!("座位已失效，ImInboundSource 退出");
            return;
        }
        let first = match rx.recv().await {
            Ok(msg) => msg,
            Err(broadcast::error::RecvError::Closed) => return,
            // Lagged（背压丢弃部分历史）：跳过本轮，下个事件重新开窗。
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
        };
        let deadline = tokio::time::Instant::now() + DEBOUNCE_WINDOW;
        let mut batch = vec![first];
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(msg)) => batch.push(msg),
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                _ => break,
            }
        }
        let brief = build_briefing(&batch);
        // kill switch 门禁（对齐心跳：置位时不唤醒 butler）。
        if super::attention::AttentionStore::new_in(&partition)
            .load()
            .kill_switch
        {
            tracing::info!("kill switch 生效，IM 来信简报已抑制");
            continue;
        }
        match super::letter::deliver(&svc, &butler_session_id, brief).await {
            Ok(()) => tracing::info!(count = batch.len(), "IM 来信简报已投递但ler"),
            Err(err) => {
                tracing::warn!(error = %err, "IM 来信简报投递失败（不重试，心跳补偿）")
            }
        }
    }
}

/// 聚合简报：逐条列出来源与正文（截断），超出上限汇总计数。
fn build_briefing(batch: &[ava_channel::model::InboundMessage]) -> String {
    let mut brief = format!("[IM 来信] 渠道收到 {} 条新消息：", batch.len());
    for (i, msg) in batch.iter().take(MAX_LISTED).enumerate() {
        let sender = msg.sender.display_name.as_deref().unwrap_or(&msg.sender.id);
        let content: String = msg.content.trim().chars().take(CONTENT_MAX_CHARS).collect();
        brief.push_str(&format!(
            "\n{}. [{}] {}：{}",
            i + 1,
            msg.channel.as_str(),
            sender,
            if content.is_empty() {
                "(无文本内容)"
            } else {
                &content
            }
        ));
    }
    if batch.len() > MAX_LISTED {
        brief.push_str(&format!("\n（另有 {} 条略）", batch.len() - MAX_LISTED));
    }
    brief.push_str("\n请判断是否需要向用户转述（send_message_to_user）或静默；渠道对话由绑定会话自行处理，无需代答。");
    brief
}

#[cfg(test)]
#[path = "im_inbound_tests.rs"]
mod tests;
