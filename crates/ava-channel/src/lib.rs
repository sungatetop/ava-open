//! # ava-channel
//!
//! 连接微信 / 钉钉 / 飞书等外部聊天渠道的信道层。作为 ava 平台的**低层协议 crate**，
//! 它不依赖 `ava-agents` / `ava-server` / `ava-transcript`，
//! 通过端口 trait（[`ChannelRouter`] / [`ChannelSink`]）由上层（`ava-server`）桥接。
//!
//! 设计要点（Deep Module）：
//! - **适配器契约** [`ChannelAdapter`]：一个实现对应一个外部平台，负责连接生命周期、
//!   入站事件接收（写入统一事件通道）与出站发送原语；平台差异收敛在适配器内部。
//! - **消息归一化**：各平台原始 payload 经 `normalize_*_payload` 纯函数转为统一的
//!   [`InboundMessage`]，运行时据此去重、加会话锁并路由。
//! - **入站/出站解耦**：入站走「适配器 → 事件通道 → 归一化 → [`ChannelBus`] → 路由」；
//!   出站走「Agent 工具 / 引擎回复 → [`ChannelBus`] → [`OutboundDispatcher`] → 适配器钩子」。
//!
//! 详细设计见 `ava/docs/ava-server/modules/channels/ava-channel-module-design.md`。

pub mod adapter;
pub mod binding;
pub mod bus;
pub mod manager;
pub mod model;
pub mod outbound;
pub mod router;
pub mod runtime;

pub use adapter::{ChannelAdapter, ChannelCapabilities, ChannelError, ChannelKind};
pub use binding::{
    extract_bot_mentions, is_allowed, should_process_in_group, FilterDecision, SessionBinding,
};
pub use bus::ChannelBus;
pub use manager::ChannelManager;
pub use model::{
    AttachmentKind, ChannelSender, ConversationKey, ConversationKind, InboundMessage,
    MessageKind, OutboundMessage, RemoteAttachment, SendReceipt,
};
pub use router::{ChannelRouter, ChannelSink};
pub use runtime::{
    normalize_dingtalk_payload, normalize_feishu_payload, normalize_wechat_payload,
    start_channel_runtime, ConversationLocks, DedupCache,
};
pub use outbound::{OutboundDispatcher, OutboundEvent};
