//! 有状态双分区 Inbox（driver 持有，对齐 dsh `ReactLoopInbox`）。
//!
//! 与 [`crate::inbox::Inbox`] 端口的关系：`StatefulInbox` 是**内核持有**的具体
//! 类型，同时**实现**该端口——runner 的确定性边界消费逻辑（`claim`/`drain`/
//! `claim_next_turn`）零改动，只是 inbox 从「宿主注入的端口实例」变为「driver
//! 持有的有状态实例」。
//!
//! 对齐 dsh `ReactLoopInbox` / onion `Inbox`（`crates/ava-core/examples/onion/
//! inbox.rs`）：
//! - **双分区**：next-turn（排队成轮，一条 = 一轮）/ next-step（step 边界整批）；
//! - **三输入通道**：`followup`（next-turn + 唤醒）/ `steer`（next-step + 唤醒）/
//!   `inject`（next-step 不唤醒）；
//! - **唤醒标志**（`AtomicBool`）：`take_wakeup` 取走即清——不留陈旧标志，
//!   inject 永不触发开轮；
//! - **等待**（`tokio::sync::Notify`）：`notified()` 供事件驱动挂起（替代轮询）；
//! - **has_pending**：任一分区非空（driver 自续判据，对齐 dsh `hasPending`）；
//! - **容量**：有背压（分区满返回错误），对齐 dsh `INBOX_CAPACITY`。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::future::BoxFuture;
use tokio::sync::Notify;

use crate::inbox::Inbox;
use crate::message::AgentMessage;

/// 分区容量（对齐 dsh `INBOX_CAPACITY`，有背压）。
pub const INBOX_CAPACITY: usize = 64;

/// 入队错误：目标分区已满。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxError {
    Full(&'static str, usize),
}

impl std::fmt::Display for InboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full(label, capacity) => write!(f, "inbox 分区 {label} 已满（容量 {capacity}）"),
        }
    }
}

impl std::error::Error for InboxError {}

/// 分区。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Partition {
    NextTurn,
    NextStep,
}

impl Partition {
    pub fn label(self) -> &'static str {
        match self {
            Self::NextTurn => "next-turn",
            Self::NextStep => "next-step",
        }
    }
}

struct InboxInner {
    next_turn: VecDeque<AgentMessage>,
    next_step: VecDeque<AgentMessage>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 有状态双分区 Inbox（`Clone` 共享同一实例）。
#[derive(Clone)]
pub struct StatefulInbox {
    inner: Arc<Mutex<InboxInner>>,
    notify: Arc<Notify>,
    wake_flag: Arc<AtomicBool>,
}

impl StatefulInbox {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(InboxInner {
                next_turn: VecDeque::new(),
                next_step: VecDeque::new(),
            })),
            notify: Arc::new(Notify::new()),
            wake_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// next-turn 分区 + 唤醒：本轮结束后独立成轮（一条排队消息 = 一轮）。
    pub fn followup(&self, message: AgentMessage) -> Result<(), InboxError> {
        self.push(Partition::NextTurn, message)?;
        self.wake_flag.store(true, Ordering::SeqCst);
        self.notify.notify_one();
        Ok(())
    }

    /// next-step 分区 + 唤醒：本轮下一个被接纳的 step 领取。
    pub fn steer(&self, message: AgentMessage) -> Result<(), InboxError> {
        self.push(Partition::NextStep, message)?;
        self.wake_flag.store(true, Ordering::SeqCst);
        self.notify.notify_one();
        Ok(())
    }

    /// next-step 分区不唤醒：等下一个被接纳的 step（不因它开新轮）。
    pub fn inject(&self, message: AgentMessage) -> Result<(), InboxError> {
        self.push(Partition::NextStep, message)
    }

    fn push(&self, partition: Partition, message: AgentMessage) -> Result<(), InboxError> {
        let mut inner = lock(&self.inner);
        let queue = match partition {
            Partition::NextTurn => &mut inner.next_turn,
            Partition::NextStep => &mut inner.next_step,
        };
        if queue.len() >= INBOX_CAPACITY {
            return Err(InboxError::Full(partition.label(), INBOX_CAPACITY));
        }
        queue.push_back(message);
        Ok(())
    }

    /// 开轮 Claiming：领取 next-turn 队首一条（claim 即移除）。
    pub fn claim_open(&self) -> Option<AgentMessage> {
        lock(&self.inner).next_turn.pop_front()
    }

    /// step 边界：整批领取 next-step（按入队序）。
    pub fn drain_next_step(&self) -> Vec<AgentMessage> {
        lock(&self.inner).next_step.drain(..).collect()
    }

    /// 任一分区有排队的消息（driver 自续判据，对齐 dsh `hasPending`）。
    pub fn has_pending(&self) -> bool {
        let inner = lock(&self.inner);
        !inner.next_turn.is_empty() || !inner.next_step.is_empty()
    }

    pub fn has_next_turn(&self) -> bool {
        !lock(&self.inner).next_turn.is_empty()
    }

    pub fn has_next_step(&self) -> bool {
        !lock(&self.inner).next_step.is_empty()
    }

    /// 取走并清除唤醒标志（driver 每次开轮前调用）。
    pub fn take_wakeup(&self) -> bool {
        self.wake_flag.swap(false, Ordering::SeqCst)
    }

    /// 等待唤醒（事件驱动挂起；替代轮询）。
    pub async fn notified(&self) {
        self.notify.notified().await;
    }

    /// 唤醒一个等待者（`notified` 挂起方）。
    pub fn notify(&self) {
        self.notify.notify_one();
    }
}

impl Default for StatefulInbox {
    fn default() -> Self {
        Self::new()
    }
}

/// 实现 [`crate::inbox::Inbox`] 端口：runner 的确定性边界消费零改动。
impl Inbox for StatefulInbox {
    fn claim(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async move { self.drain_next_step() })
    }

    fn drain(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async move { self.drain_next_step() })
    }

    fn claim_next_turn(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async move { self.claim_open().into_iter().collect() })
    }

    fn has_pending(&self) -> bool {
        self.has_pending()
    }

    fn wait_idle(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.notified().await })
    }
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
