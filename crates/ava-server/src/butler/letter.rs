//! `letter` — 系统信件统一投递入口（A1-4 信件合流）。
//!
//! 五类系统信件（结算 / 审批 / 心跳 / IM 来信 / 文件变更简报）统一经
//! [`deliver`] 投递 butler 会话：
//!
//! - butler 空闲 → `send_delegated` 启动 run 消费（既有 `RunSource::Delegated`
//!   审计链路，行为与迁移前一致）；
//! - butler 运行中 → `send_delegated` 返回 `Queued`（条目已入 follow_up
//!   next-turn 队列），撤回该条目改走 **steering 步间插话**：
//!   `take_steering()` 整批认领使多封并发信件合并为同一次模型输入，不额外
//!   开启新轮（不重读 transcript、不重新检索记忆）；与用户消息的 follow_up
//!   通道隔离（用户消息轮边界每轮一条的独占语义不降）。
//!
//! 语义对齐 `SteeringQueue::notify_worker_completion`（worker 完成 → 通知父
//! agent 的既有先例，此处父 agent 为 butler 会话）；meta 插话不进用户可见
//! 对话流（prompt.rs「对话流不是工作日志」）。
//!
//! kill switch 门禁保留在各信件源（抑制即不入队）；本模块只负责投递通道选择。

use std::sync::Arc;

use crate::sessions::{NoticeJournal, SendOutcome, SessionService};

/// 系统信件统一投递（结算/审批/心跳/IM/文件简报）。
///
/// 空闲 → 启动 run 消费；运行中 → 撤回刚入 follow_up 的条目改插话。撤回失败
/// （条目已注入的竞态窗口）不重复投递，仅留痕。
pub(crate) async fn deliver(
    svc: &Arc<SessionService>,
    butler_id: &str,
    brief: String,
) -> Result<(), String> {
    // 程序化路径（信件投递无请求身份上下文）：按座位分区解析（显式化）。
    let partition = svc.partition_for_current();
    match svc
        .send_delegated(&partition, butler_id, brief.clone(), false)
        .await?
    {
        SendOutcome::Started | SendOutcome::Forced => Ok(()),
        SendOutcome::Queued { item_id } => {
            if svc.cancel_steering(&partition, butler_id, &item_id).await? {
                // 信件为通知类条目：volatile（重启不恢复，方案 §7）。
                svc.notify_session(butler_id, &brief, NoticeJournal::Volatile)
            } else {
                tracing::debug!(butler = %butler_id, %item_id, "信件条目已注入，跳过插话改投");
                Ok(())
            }
        }
    }
}

#[cfg(test)]
#[path = "letter_tests.rs"]
mod tests;
