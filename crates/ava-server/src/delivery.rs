//! 出站分发层：会话事件按来源（[`MessageOrigin`]）扇出到各接收端。
//!
//! 目标模型（见 docs/ava-server/design/session-hub-unification-design.md）：会话核心枢纽
//! 不感知平台；入口在提交回合前登记来源身份；本层常驻消费会话事件并映射为
//! 各接收端协议。桌面 WS 由前端直接订阅 `/ws/session/{id}`，不经本层。
//!
//! 时序契约：[`DeliveryRouter::attach`] 在调用方上下文**同步完成订阅**后才
//! spawn 消费任务——必须在 `submit` 之前调用，杜绝 spawn 调度延迟导致首批
//! 事件（turn_start / 早期增量）丢失。
//!
//! 与旧 `start_reply_watch`（每轮临时任务 + 300s 超时）的差异：
//! - 每会话一个常驻任务，回合结束不销毁，下一轮无需重建（消除超时竞态：
//!   回复晚于超时到达不再丢事件）；
//! - 回复目标（`reply_to_message_id`）每事件实时从 [`OriginRegistry`] 读取，
//!   多轮期间新入站消息立即生效；
//! - 事件 → 协议的映射收敛到 [`DeliverySink`] 实现，新接收端零核心改动。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::broadcast;

use ava_channel::adapter::ReasoningPreview;
use ava_channel::bus::ChannelBus;
use ava_channel::model::ChannelKind;
use ava_channel::OutboundEvent;

use crate::session_run::SessionEvent;
use crate::sessions::SessionService;

/// 会话来源身份（出站路由依据；由入口登记，不落盘）。
///
/// Channel 变体由渠道绑定派生；群聊 / A2A / Task 变体随后续分期接入
/// （P3 群聊对齐时新增 `GroupChat`）。
#[derive(Debug, Clone)]
pub enum MessageOrigin {
    /// 渠道会话：回复经 `ChannelBus` 投递到对应平台会话。
    Channel {
        channel: ChannelKind,
        target_id: String,
        reply_to_message_id: Option<String>,
    },
}

/// 来源身份登记表（会话 id → 来源）。内存态：重启后由入口重新登记，
/// 与旧 `reply_targets` 同语义。
#[derive(Default)]
pub struct OriginRegistry {
    origins: Mutex<HashMap<String, MessageOrigin>>,
}

impl OriginRegistry {
    pub fn upsert(&self, session_id: &str, origin: MessageOrigin) {
        self.origins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), origin);
    }

    pub fn get(&self, session_id: &str) -> Option<MessageOrigin> {
        self.origins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
    }

    pub fn remove(&self, session_id: &str) {
        self.origins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }
}

/// 出站接收端：把会话事件映射为某一类接收端的协议投递。
///
/// 实现方预期：只读入参、经自身持有的下发通道投递（如 `ChannelBus`），
/// 不做会话状态管理；`accepts` 按 origin 类别自筛，路由器不做业务过滤。
pub trait DeliverySink: Send + Sync {
    /// 接收端标识（日志/排障用）。
    fn id(&self) -> &'static str;

    /// 是否处理该来源的事件。
    fn accepts(&self, origin: &MessageOrigin) -> bool;

    /// 投递一个会话事件。
    fn deliver<'a>(
        &'a self,
        session_id: &'a str,
        origin: &'a MessageOrigin,
        event: &'a SessionEvent,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// 出站分发器：每会话一个常驻消费任务，按来源扇出到各 sink。
pub struct DeliveryRouter {
    sessions: Arc<OnceLock<Arc<SessionService>>>,
    registry: Arc<OriginRegistry>,
    sinks: Vec<Arc<dyn DeliverySink>>,
    tasks: Arc<Mutex<HashMap<String, tokio::task::JoinHandle<()>>>>,
}

impl DeliveryRouter {
    /// 创建分发器。`sessions` 与 `ChannelService` 共享同一 `OnceLock`
    /// （sessions 构造完成后由 `attach_sessions` 注入）。
    pub fn new(
        sessions: Arc<OnceLock<Arc<SessionService>>>,
        sinks: Vec<Arc<dyn DeliverySink>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            sessions,
            registry: Arc::new(OriginRegistry::default()),
            sinks,
            tasks: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// 登记来源身份并确保该会话的常驻分发任务在跑。
    ///
    /// 必须先于 `submit` 调用：订阅在本方法内同步完成（调用方 await），
    /// 先订阅后提交。
    pub async fn attach(&self, session_id: &str, origin: MessageOrigin) {
        self.registry.upsert(session_id, origin);
        if self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id)
        {
            return;
        }
        let Some(sessions) = self.sessions.get().cloned() else {
            tracing::warn!("delivery: sessions not attached, origin registered without watch");
            return;
        };
        // 先订阅（同步 await，调用方上下文）后 spawn：见模块文档时序契约。
        // 程序化路径（渠道出站分发无请求身份上下文）：座位分区解析（显式化）。
        let partition = sessions.partition_for_current();
        let rx = match sessions.subscribe(&partition, session_id).await {
            Ok(rx) => rx,
            Err(e) => {
                tracing::debug!(%e, session = %session_id, "delivery: subscribe failed");
                return;
            }
        };
        let task = self.spawn_consumer(session_id.to_string(), rx);
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), task);
    }

    /// 注销来源身份并终止该会话的分发任务（渠道解绑 / 会话重建时调用）。
    pub fn detach(&self, session_id: &str) {
        self.registry.remove(session_id);
        if let Some(task) = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id)
        {
            task.abort();
        }
    }

    fn spawn_consumer(
        &self,
        session_id: String,
        mut rx: broadcast::Receiver<SessionEvent>,
    ) -> tokio::task::JoinHandle<()> {
        let registry = Arc::clone(&self.registry);
        let tasks = Arc::clone(&self.tasks);
        let sinks = self.sinks.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        // 每事件实时读取当前来源：多轮期间新入站消息的
                        // reply_to_message_id 立即生效。
                        let Some(origin) = registry.get(&session_id) else {
                            break;
                        };
                        for sink in &sinks {
                            if sink.accepts(&origin) {
                                sink.deliver(&session_id, &origin, &event).await;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(skipped = n, session = %session_id, "delivery events lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            registry.remove(&session_id);
            tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&session_id);
        })
    }
}

/// 渠道出站 sink：会话事件 → [`OutboundEvent`] → [`ChannelBus`]。
///
/// 映射语义与旧 `start_reply_watch` 逐条一致：
/// - Delta：流式增量（适配器可选钩子，未覆写的平台为 no-op）；
/// - Reasoning：思考流增量（display-only）；飞书渠道受
///   `reasoning_preview` 配置过滤，`off` 时在本层直接丢弃（不进 bus）；
/// - AssistantMessage：带工具调用的轮次是中间态（有文案则作为独立过程反馈
///   消息发送，不终结）；仅无工具调用的收尾轮才是最终回答；收尾轮两空
///   （无文案且无工具）时补发 [`EMPTY_TURN_NOTICE`] 兜底；
/// - ToolStarted：过程反馈（「正在执行工具」）；
/// - TurnEnd：收尾信号（适配器清理流式状态）。
pub struct ChannelSink {
    bus: Arc<ChannelBus>,
    /// 渠道配置句柄（与 `ChannelService` 共享同一 `Arc<Mutex<_>>`，用户分区
    /// 动态解析，配置热更新与切号重载后过滤行为实时生效）。
    config: Arc<Mutex<crate::channel_partition::PartitionConfig>>,
}

impl ChannelSink {
    pub(crate) fn new(
        bus: Arc<ChannelBus>,
        config: Arc<Mutex<crate::channel_partition::PartitionConfig>>,
    ) -> Arc<Self> {
        Arc::new(Self { bus, config })
    }

    /// 思考预览开关：仅飞书有 per-channel 配置；未配置（或其他渠道）默认
    /// 放行（无钩子的适配器为 no-op，无副作用）。
    fn reasoning_allowed(&self, channel: &ChannelKind) -> bool {
        if channel.as_str() != ChannelKind::FEISHU {
            return true;
        }
        let mut guard = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.ensure_partition();
        guard
            .config
            .feishu
            .as_ref()
            .map(|f| f.reasoning_preview != ReasoningPreview::Off)
            .unwrap_or(true)
    }
}

/// 空最终轮提示文案：收尾轮无文案且无工具调用时补发（如模型输出上限被
/// 思考占满，正常路径无任何内容到达渠道，形成静默黑洞）。
const EMPTY_TURN_NOTICE: &str = "（本轮没有文本回复，可能被输出上限截断）";

impl DeliverySink for ChannelSink {
    fn id(&self) -> &'static str {
        "channel"
    }

    fn accepts(&self, origin: &MessageOrigin) -> bool {
        matches!(origin, MessageOrigin::Channel { .. })
    }

    fn deliver<'a>(
        &'a self,
        _session_id: &'a str,
        origin: &'a MessageOrigin,
        event: &'a SessionEvent,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let (channel, target_id, reply_to_message_id) = match origin {
                MessageOrigin::Channel {
                    channel,
                    target_id,
                    reply_to_message_id,
                } => (channel, target_id, reply_to_message_id),
            };
            match event {
                SessionEvent::AssistantDelta { text } => {
                    // typing_target 与 reply_to_message_id 同源（attach 时登记的
                    // origin 入站消息 id），供飞书等平台挂 typing 表情回应。
                    self.bus.publish_event(OutboundEvent::Delta {
                        channel: channel.clone(),
                        target_id: target_id.clone(),
                        text: text.clone(),
                        typing_target: reply_to_message_id.clone(),
                    });
                }
                SessionEvent::ReasoningDelta { text } => {
                    // 思考流增量（display-only）：off 配置在 sink 侧直接
                    // 丢弃，不进 bus。
                    if self.reasoning_allowed(channel) {
                        self.bus.publish_event(OutboundEvent::Reasoning {
                            channel: channel.clone(),
                            target_id: target_id.clone(),
                            text: text.clone(),
                        });
                    }
                }
                SessionEvent::AssistantMessage {
                    text, tool_calls, ..
                } => {
                    let send_text = !tool_calls.is_empty() && !text.is_empty();
                    let is_final = tool_calls.is_empty() && !text.is_empty();
                    if send_text || is_final {
                        self.bus.publish_event(OutboundEvent::Message {
                            channel: channel.clone(),
                            target_id: target_id.clone(),
                            text: text.clone(),
                            reply_to_message_id: reply_to_message_id.clone(),
                            attachments: vec![],
                        });
                    } else if tool_calls.is_empty() {
                        // 空最终轮兜底：收尾轮无文案且无工具调用（两空，即
                        // is_final 判定的补集终态）原本不发送任何内容，补发
                        // 提示消除黑洞。带工具调用的空文案轮是中间态（工具
                        // 随后执行），保持现状不提示。
                        self.bus.publish_event(OutboundEvent::Message {
                            channel: channel.clone(),
                            target_id: target_id.clone(),
                            text: EMPTY_TURN_NOTICE.to_string(),
                            reply_to_message_id: reply_to_message_id.clone(),
                            attachments: vec![],
                        });
                    }
                }
                SessionEvent::ToolStart { name, args, .. } => {
                    self.bus.publish_event(OutboundEvent::ToolStarted {
                        channel: channel.clone(),
                        target_id: target_id.clone(),
                        tool_name: name.clone(),
                        args: compact_tool_args(args),
                    });
                }
                SessionEvent::ToolEnd { name, .. } => {
                    // 完成停留语义（对齐 openclaw）：仅转发工具名，完成态行
                    // 由渠道侧组装（无 args）。
                    self.bus.publish_event(OutboundEvent::ToolFinished {
                        channel: channel.clone(),
                        target_id: target_id.clone(),
                        tool_name: name.clone(),
                    });
                }
                SessionEvent::RunEnd { .. } => {
                    // run 终态出站（每 turn 的 turn_end 轻事件不出站，保持
                    // 渠道侧「一次回复收尾」语义不变）。
                    self.bus.publish_event(OutboundEvent::TurnEnd {
                        channel: channel.clone(),
                        target_id: target_id.clone(),
                    });
                }
                _ => {}
            }
        })
    }
}

/// 工具状态行 sink 侧参数摘要上限（字节）：防总线大 payload。
const TOOL_ARGS_MAX_BYTES: usize = 300;

/// 紧凑序列化工具参数并按字节截断（UTF-8 边界安全，≤300 字节）。
///
/// `null`（无参数）映射为 `None`；序列化失败亦返回 `None`。
fn compact_tool_args(args: &serde_json::Value) -> Option<String> {
    if args.is_null() {
        return None;
    }
    let s = serde_json::to_string(args).ok()?;
    if s.len() <= TOOL_ARGS_MAX_BYTES {
        return Some(s);
    }
    let mut end = TOOL_ARGS_MAX_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    Some(s[..end].to_string())
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
