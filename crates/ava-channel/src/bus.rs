//! 消息总线：入站/出站双通道，解耦「适配器 → 归一化 → 路由」与「Agent → 统一出站分发」。
//!
//! 出站链路真正接线：
//! 出站消费者解析 [`OutboundEvent`] → 按 channel 取适配器 → 由
//! [`crate::outbound::OutboundDispatcher`] 按事件语义调用适配器钩子发送。

use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::model::{InboundMessage, OutboundMessage};
use crate::outbound::OutboundEvent;

/// 总线事件：入站（平台 → Agent）或出站（Agent → 平台）。
#[derive(Debug, Clone)]
pub enum ChannelEvent {
    Inbound(Box<InboundMessage>),
    Outbound(Box<OutboundEvent>),
}

/// 入站/出站消息总线。
#[derive(Clone)]
pub struct ChannelBus {
    tx: UnboundedSender<ChannelEvent>,
    rx: Arc<StdMutex<Option<UnboundedReceiver<ChannelEvent>>>>,
}

impl Default for ChannelBus {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelBus {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            tx,
            rx: Arc::new(StdMutex::new(Some(rx))),
        }
    }

    /// 发布事件（任意线程/任务可调用，sender 可克隆）。
    pub fn publish(&self, event: ChannelEvent) {
        let _ = self.tx.send(event);
    }

    /// 入站入队。
    pub fn publish_inbound(&self, msg: InboundMessage) {
        self.publish(ChannelEvent::Inbound(Box::new(msg)));
    }

    /// 出站入队。
    ///
    /// `OutboundMessage` 统一包装为 [`OutboundEvent::Send`]，与引擎回复事件
    /// 走同一条出站通道，由运行时 [`crate::outbound::OutboundDispatcher`] 分发。
    pub fn publish_outbound(&self, msg: OutboundMessage) {
        self.publish(ChannelEvent::Outbound(Box::new(OutboundEvent::Send(Box::new(msg)))));
    }

    /// 发布出站事件（上层把引擎广播映射为 [`OutboundEvent`] 后调用）。
    pub fn publish_event(&self, evt: OutboundEvent) {
        self.publish(ChannelEvent::Outbound(Box::new(evt)));
    }

    /// 一次性取出消费端（运行时监听任务唯一持有）。
    pub fn take_receiver(&self) -> Option<UnboundedReceiver<ChannelEvent>> {
        match self.rx.lock() {
            Ok(mut guard) => guard.take(),
            // 锁中毒视为无接收端。
            Err(_) => None,
        }
    }
}

#[cfg(test)]
#[path = "bus_tests.rs"]
mod tests;
