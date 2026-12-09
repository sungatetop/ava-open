//! 轮内排队消息端口（Inbox）：宿主持有队列唯一事实源，内核在确定性边界
//! 批量取走（对齐 dsh agent inbox 与 ava-core D-021/D-022 历史裁定）。
//!
//! 与 [`crate::hooks::PrepareStep`]（易失投影注入）的分层边界：本端口只承载
//! **已排队消息**——有背压、可撤回/编辑、run 收尾后可能残留（宿主据
//! [`Inbox::has_pending`] 拉起新 run 消费）。易失投影（reminder bus / slot
//! 快照等任意时刻轮询都有产出的状态源）**不得**纳入本端口：若进
//! [`Inbox::drain`]，轮尾采样永非空、turn 永不收尾（D-022 裁定）。

use futures_util::future::BoxFuture;

use crate::message::AgentMessage;

/// 轮内排队消息端口（宿主实现）。harness 为内核+driver 合体，故在 ava-core
/// `loop/ports/inbox.rs` 的 `claim/drain` 之上补 next-turn 消费与 `has_pending`。
///
/// 双分区语义（D-021）：
/// - **next-turn**：运行中排队的用户消息——每轮由 [`Inbox::claim_next_turn`]
///   取一条开新轮（D-019：一条排队消息即一轮 turn）；
/// - **next-step**：用户插话与系统事件通知——每 step 由 [`Inbox::claim`]
///   取走全部批次注入。
///
/// 契约：实现方不得 panic、不得阻塞；`claim`/`drain` 取走的消息即从队列
/// 移除（消费即确认），取消/收尾路径不回调——内核只在即将发请求或轮尾
/// 续命判定时调用，取走即注入落盘。
pub trait Inbox: Send + Sync {
    /// step 前采样：取走 next-step 分区全部排队消息（插话 + 通知批次）。
    fn claim(&self) -> BoxFuture<'_, Vec<AgentMessage>>;

    /// 轮尾续命采样：语义同 [`Inbox::claim`]——只取已排队消息，不刷新易失
    /// 投影。默认委托 [`Inbox::claim`]。
    fn drain(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        self.claim()
    }

    /// turn 边界：取下一条 next-turn 排队用户消息及其随行 meta 注入段开启新
    /// 轮（D-019：一条排队消息即一轮 turn；随行 meta 段为公告序中的先行 user
    /// meta 消息，与主输入同轮落盘）。空 Vec = 无排队轮输入。
    fn claim_next_turn(&self) -> BoxFuture<'_, Vec<AgentMessage>>;

    /// 双分区是否仍有待消费消息（run 收尾 pull-up 判定用；内核循环不依赖）。
    fn has_pending(&self) -> bool;

    /// 挂起等待下一次投递/唤醒（常驻驱动用）。驱动循环在 inbox 空时调用
    /// 此方法挂起，收到新投递（`followup`/`steer` 唤醒）后返回继续。默认
    /// 空实现 = 立即返回（非常驻端口，驱动按「inbox 空即收口」语义处理）。
    fn wait_idle(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}
