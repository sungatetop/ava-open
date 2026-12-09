//! 路由端口：`ava-channel` 与上层（`ava-server`）之间的桥接契约。
//!
//! 两个端口均由上层实现，保证本 crate 不依赖引擎/会话：
//! - [`ChannelRouter`]：消费已归一化、已去重、已加会话锁的入站消息；
//! - [`ChannelSink`]：把 Agent 出站消息投递到目标渠道（内部选回复策略）。

use std::future::Future;
use std::pin::Pin;

use crate::adapter::ChannelError;
use crate::model::{InboundMessage, OutboundMessage, SendReceipt};

/// 入站路由端口：由上层（ava-server）实现「消息 → 会话/引擎」的绑定与派发。
///
/// 本 trait 需作为 trait object 使用（[`crate::runtime::start_channel_runtime`] 以
/// `Arc<dyn ChannelRouter>` 持有），异步方法以显式 boxed future 声明。
pub trait ChannelRouter: Send + Sync {
    /// 处理一条已归一化、已去重、已加会话锁的入站消息。
    fn dispatch_inbound(
        &self,
        msg: InboundMessage,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// 出站发送端口：Agent 工具/上层调用，把回复投递到目标渠道。
pub trait ChannelSink: Send + Sync {
    /// 发送一条出站消息（内部选回复策略），返回回执。
    fn send(
        &self,
        out: OutboundMessage,
    ) -> Pin<Box<dyn Future<Output = Result<SendReceipt, ChannelError>> + Send + '_>>;
}
