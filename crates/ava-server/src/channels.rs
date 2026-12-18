//! 渠道服务：装配 `ava-channel` 的 `ChannelManager` / `ChannelBus`，实现
//! `ChannelRouter` 端口，管理渠道配置（非敏感字段落盘 + 敏感凭据走 `SecretStore`）,
//! 并把入站消息路由到会话引擎、出站消息经回复策略投递回渠道。
//!
//! 依赖方向：`ava-server` → `ava-channel`（低层协议 crate 不反向依赖）。

use std::sync::{Arc, Mutex, OnceLock};

use serde_json::json;
use tokio::sync::{broadcast, RwLock};

use ava_harness::transcript::UserPartition;

use ava_channel::adapter::dingtalk::DingTalkAdapter;
use ava_channel::adapter::feishu::FeishuAdapter;
use ava_channel::adapter::wechat::WechatAdapter;
use ava_channel::adapter::{
    ChannelConfig as ChannelConfigFile, ChannelError, FeishuConfig, WechatConfig,
};
use ava_channel::binding::{
    extract_bot_mentions, is_allowed, parse_command, should_process_in_group,
    strip_leading_mentions, FilterDecision,
};
use ava_channel::bus::ChannelBus;
use ava_channel::manager::ChannelManager;
use ava_channel::model::{
    AttachmentKind, ChannelKind, InboundMessage, OutboundMessage, SendReceipt,
};
use ava_channel::router::{ChannelRouter, ChannelSink};
use ava_channel::runtime::start_channel_runtime;

use crate::channel_partition::{PartitionBindings, PartitionConfig};
use crate::channel_tools::ChannelInfoTool;
use crate::delivery::{DeliveryRouter, MessageOrigin};
use crate::seat::SeatSlot;
use crate::sessions::{AttachmentInput, SessionService};

/// 渠道凭据快照：从 `SecretStore` 解析出的渠道密钥（不持有存储锁）。
///
/// 供 `rebuild_adapters` 使用，避免在跨 `.await` 时持有 `std::sync::MutexGuard`
/// （其非 `Send`，会导致 axum handler future 不满足 `Handler` bound）。
#[derive(Debug, Clone, Default)]
pub struct ChannelSecrets {
    pub wechat_token: Option<String>,
    pub dingtalk_client_secret: String,
    pub feishu_app_secret: String,
}

impl ChannelSecrets {
    /// 从 `SecretStore` 解析指定分区的渠道凭据快照。
    pub fn resolve(partition: &UserPartition, store: &crate::secrets::SecretStore) -> Self {
        Self {
            wechat_token: store.get_in(partition, "channel:wechat:token"),
            dingtalk_client_secret: store
                .get_in(partition, "channel:dingtalk:client_secret")
                .unwrap_or_default(),
            feishu_app_secret: store
                .get_in(partition, "channel:feishu:app_secret")
                .unwrap_or_default(),
        }
    }
}

/// 渠道服务：持有 manager / bus，负责装配、启停与配置持久化。
///
/// 配置与绑定落盘经 [`PartitionConfig`] / [`PartitionBindings`] 用户分区动态
/// 解析（登录 → `users/<uid>/`，未登录回退公共根）；分区切换时由
/// [`ChannelService::ensure_current_partition`] 重载并重建适配器。
pub struct ChannelService {
    pub manager: Arc<ChannelManager>,
    pub bus: Arc<ChannelBus>,
    /// 数据根目录（未登录时入站会话分区回退公共根）。
    data_dir: std::path::PathBuf,
    /// 当前座位槽（P5）：入站会话归属座位分区。
    seat: Arc<SeatSlot>,
    config: Arc<Mutex<PartitionConfig>>,
    /// 会话服务（延迟注入，避免构造期循环依赖）。
    sessions: Arc<OnceLock<Arc<SessionService>>>,
    /// 会话绑定映射（external 会话键 ↔ ava 会话），持久化到当前用户分区。
    bindings: Arc<Mutex<PartitionBindings>>,
    /// 出站分发器：会话事件按来源（`MessageOrigin`）扇出到渠道出站总线。
    router: Arc<DeliveryRouter>,
    /// 渠道运行时任务句柄。
    runtime_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 全局渠道事件广播（sessions_changed / session_update），供桌面端 WS 常驻订阅。
    events: broadcast::Sender<serde_json::Value>,
    /// IM 入站广播（butler ImInboundSource 订阅；与桌面 events 流解耦）。
    im_inbound: broadcast::Sender<InboundMessage>,
    /// 当前激活工作空间路径（全局共享状态，由 AppState 注入，供入站会话归属读取）。
    active_workspace: Arc<RwLock<Option<String>>>,
}

impl ChannelService {
    pub fn new(
        data_dir: &std::path::Path,
        active_workspace: Arc<RwLock<Option<String>>>,
        seat: Arc<SeatSlot>,
    ) -> Self {
        let config = Arc::new(Mutex::new(PartitionConfig::new(
            data_dir,
            Arc::clone(&seat),
        )));
        let bindings = Arc::new(Mutex::new(PartitionBindings::new(
            data_dir,
            Arc::clone(&seat),
        )));
        let (events_tx, _) = broadcast::channel(256);
        let (im_inbound_tx, _) = broadcast::channel(32);
        let sessions: Arc<OnceLock<Arc<SessionService>>> = Arc::new(OnceLock::new());
        let bus = Arc::new(ChannelBus::new());
        // 出站分发：渠道 sink 消费会话事件映射为 OutboundEvent（P1 收口，
        // 取代每轮临时 reply watch；桌面 WS 由前端直连不经此层）。
        // sink 共享同一配置句柄（如飞书 reasoning_preview 过滤实时生效）。
        let router = DeliveryRouter::new(
            Arc::clone(&sessions),
            vec![crate::delivery::ChannelSink::new(
                Arc::clone(&bus),
                Arc::clone(&config),
            )],
        );
        Self {
            manager: Arc::new(ChannelManager::new()),
            bus,
            data_dir: data_dir.to_path_buf(),
            seat,
            config,
            sessions,
            bindings,
            router,
            runtime_handle: Mutex::new(None),
            events: events_tx,
            im_inbound: im_inbound_tx,
            active_workspace,
        }
    }

    /// 注入会话服务（在 `build_state` 中 sessions 构造完成后调用）。
    pub fn attach_sessions(&self, sessions: Arc<SessionService>) {
        let _ = self.sessions.set(sessions);
    }

    /// 句柄装配期工具供给：按会话 id 反查渠道绑定，重建会话级 ChannelInfo。
    ///
    /// 这是渠道会话工具面的**唯一注入路径**（创建与重启水合同源）：会话级附加
    /// 工具不做创建期快照，统一由 `restore_scope_and_tools` 在句柄装配时调用
    /// 本方法（对齐 openclaw「工具 = 上下文派生」模式，绑定文件为单一事实源，
    /// /new、重启、绑定迁移自动一致）。未绑定返回空。
    ///
    /// 会话键格式 `channel:account:conversation[:root]`；装配期无法区分群聊/
    /// 单聊，统一以键中会话 ID 作默认 chat_id（单聊对 members/chat_info 的查询
    /// 在渠道 API 处报错，不影响显式传参调用）。
    pub(crate) fn restore_session_tools(
        &self,
        session_id: &str,
    ) -> Vec<Arc<dyn ava_harness::tool::AgentTool>> {
        // guard 先绑定再借用（key 借自 map，语句内联临时 guard 会 E0716）。
        let mut bindings = self
            .bindings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(key) = bindings.key_for_session(session_id) else {
            return Vec::new();
        };
        let mut parts = key.splitn(4, ':');
        let channel = parts.next().unwrap_or_default();
        let Some(conversation) = parts.nth(1).filter(|c| !c.is_empty()) else {
            return Vec::new();
        };
        if channel.is_empty() {
            return Vec::new();
        }
        vec![Arc::new(ChannelInfoTool::new(
            Arc::clone(&self.manager),
            Some(ChannelKind::new(channel)),
            Some(conversation.to_string()),
        ))]
    }

    /// 全局事件广播发送器（供自动化任务开始/结束时广播 `sessions_changed`，
    /// 前端常驻 WS 订阅收到后刷新侧边栏，任务会话即时可见）。
    pub fn event_sender(&self) -> broadcast::Sender<serde_json::Value> {
        self.events.clone()
    }

    /// 依据当前配置 + 密钥重建全部适配器并注册到 manager。
    ///
    /// 会先停止旧实例（若正在运行）再注册新实例，避免同平台双连接冲突。
    /// `secrets` 为已解析的渠道凭据快照（不持有存储锁，避免跨 await 持锁）。
    pub async fn rebuild_adapters(&self, secrets: &ChannelSecrets) {
        let config = self.config();
        let mut registered: Vec<ChannelKind> = Vec::new();

        if let Some(c) = config.wechat.as_ref() {
            let token = secrets.wechat_token.clone().or_else(|| c.token.clone());
            let adapter = Arc::new(WechatAdapter::new(WechatConfig {
                is_enabled: c.is_enabled,
                token,
                base_url: c.base_url.clone(),
                ilink_user_id: c.ilink_user_id.clone(),
            }));
            self.manager.replace(adapter).await;
            registered.push(ChannelKind::new(ChannelKind::WECHAT));
        }
        if let Some(c) = config.dingtalk.as_ref() {
            let client_secret = if !secrets.dingtalk_client_secret.is_empty() {
                secrets.dingtalk_client_secret.clone()
            } else {
                c.client_secret.clone().unwrap_or_default()
            };
            // 配置面为同一结构：克隆后仅回填密钥（config 中恒为空，由密钥库注入）。
            // 去重缓存按用户分区落盘（seen_path 覆盖适配器默认的全局根解析）。
            let mut dingtalk = c.clone();
            dingtalk.client_secret = Some(client_secret);
            dingtalk.seen_path = Some(
                self.partition_dir()
                    .join("channels")
                    .join("dingtalk")
                    .join(format!("seen_{}.json", c.client_id)),
            );
            let adapter = Arc::new(DingTalkAdapter::new(dingtalk));
            self.manager.replace(adapter).await;
            registered.push(ChannelKind::new(ChannelKind::DINGTALK));
        }
        if let Some(c) = config.feishu.as_ref() {
            let app_secret = if !secrets.feishu_app_secret.is_empty() {
                secrets.feishu_app_secret.clone()
            } else {
                c.app_secret.clone().unwrap_or_default()
            };
            let adapter = Arc::new(FeishuAdapter::new(FeishuConfig {
                app_id: c.app_id.clone(),
                app_secret: Some(app_secret),
                is_enabled: c.is_enabled,
                reasoning_preview: c.reasoning_preview,
                card_title: c.card_title.clone(),
            }));
            self.manager.replace(adapter).await;
            registered.push(ChannelKind::new(ChannelKind::FEISHU));
        }
        tracing::info!(?registered, "channels: adapters rebuilt");
    }

    /// 启动渠道运行时（消费事件通道 + 总线，路由到会话）。幂等。
    pub fn start_runtime(&self) {
        if self
            .runtime_handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return;
        }
        let router: Arc<dyn ChannelRouter> = Arc::new(self.clone_router());
        let handle = tokio::spawn(start_channel_runtime(
            Arc::clone(&self.manager),
            Arc::clone(&self.bus),
            router,
        ));
        *self
            .runtime_handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }

    /// 启动所有「已配置且启用」的平台（服务启动时自动拉起）。
    ///
    /// 幂等：各适配器 `start` 内部有 `is_running` 守卫，已运行则直接返回。
    pub async fn auto_start(&self) {
        let config = self.config();
        let mut started: Vec<ChannelKind> = Vec::new();
        for (channel, enabled) in [
            (
                ChannelKind::new(ChannelKind::WECHAT),
                config
                    .wechat
                    .as_ref()
                    .map(|c| c.is_enabled)
                    .unwrap_or(false),
            ),
            (
                ChannelKind::new(ChannelKind::DINGTALK),
                config
                    .dingtalk
                    .as_ref()
                    .map(|c| c.is_enabled)
                    .unwrap_or(false),
            ),
            (
                ChannelKind::new(ChannelKind::FEISHU),
                config
                    .feishu
                    .as_ref()
                    .map(|c| c.is_enabled)
                    .unwrap_or(false),
            ),
        ] {
            if !enabled {
                continue;
            }
            match self.manager.start(channel.clone()).await {
                Ok(()) => started.push(channel),
                Err(e) => tracing::warn!(channel = %channel, %e, "channels: auto_start failed"),
            }
        }
        if !started.is_empty() {
            tracing::info!(?started, "channels: auto-started enabled platforms");
        }
    }

    fn clone_router(&self) -> ChannelServiceRouter {
        ChannelServiceRouter {
            sessions: Arc::clone(&self.sessions),
            bindings: Arc::clone(&self.bindings),
            data_dir: self.data_dir.clone(),
            seat: Arc::clone(&self.seat),
            router: Arc::clone(&self.router),
            config: Arc::clone(&self.config),
            bus: Arc::clone(&self.bus),
            events: self.events.clone(),
            im_inbound: self.im_inbound.clone(),
            active_workspace: Arc::clone(&self.active_workspace),
        }
    }

    /// 订阅 IM 入站广播（butler ImInboundSource 消费；广播背压 = Lagged 丢弃，
    /// fire-and-forget 语义与设计 §5.4 P2 一致）。
    pub fn subscribe_im_inbound(&self) -> broadcast::Receiver<InboundMessage> {
        self.im_inbound.subscribe()
    }

    /// 订阅全局渠道事件流（桌面端 `/ws/events` 常驻订阅）。
    pub fn subscribe_events(&self) -> broadcast::Receiver<serde_json::Value> {
        self.events.subscribe()
    }

    /// 当前分区根（适配器派生文件按用户分区落盘）。
    fn partition_dir(&self) -> std::path::PathBuf {
        let mut guard = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.ensure_partition();
        guard.partition_dir()
    }

    /// 确保配置 / 绑定 / 适配器与当前用户分区一致（登录、切号后的收敛入口）。
    ///
    /// 分区未变化时为廉价 no-op（两次 `current_user` 比对）；变化时停掉旧分区
    /// 遗留的全部适配器，再按新分区配置 + 凭据重建——避免把上一账号的渠道
    /// 连接态暴露给当前账号。
    pub async fn ensure_current_partition(&self, secrets: &ChannelSecrets) {
        let config_changed = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_partition();
        let bindings_changed = self
            .bindings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ensure_partition();
        if config_changed || bindings_changed {
            self.manager.stop_all().await;
            self.rebuild_adapters(secrets).await;
            tracing::info!("channels: user partition switched, adapters rebuilt");
        }
    }

    /// 当前渠道配置（克隆，供 handler 读取；分区变化时先重载）。
    pub fn config(&self) -> ChannelConfigFile {
        let mut guard = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.ensure_partition();
        guard.config.clone()
    }

    /// 更新渠道配置并落盘到当前分区；随后重建适配器。
    pub async fn set_config(&self, config: ChannelConfigFile, secrets: &ChannelSecrets) {
        let json = serde_json::to_string_pretty(&config).unwrap_or_default();
        {
            let mut guard = self
                .config
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.ensure_partition();
            let _ = std::fs::write(guard.path(), json);
            guard.config = config;
        }
        self.rebuild_adapters(secrets).await;
    }

    /// 启动指定平台（自动启动运行时），并持久化 `is_enabled` 以便状态回显与重启恢复。
    pub async fn start(&self, channel: ChannelKind) -> Result<(), ChannelError> {
        self.start_runtime();
        self.manager.start(channel.clone()).await?;
        self.set_channel_enabled(channel, true);
        Ok(())
    }

    /// 停止指定平台，并持久化 `is_enabled = false`。
    pub async fn stop(&self, channel: ChannelKind) -> Result<(), ChannelError> {
        self.manager.stop(channel.clone()).await?;
        self.set_channel_enabled(channel, false);
        Ok(())
    }

    /// 更新指定平台的 `is_enabled` 并落盘（不重建适配器，仅同步状态位）。
    fn set_channel_enabled(&self, channel: ChannelKind, enabled: bool) {
        let mut guard = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 读取、分区检查与落盘同锁完成，避免座位切换时写入他人分区。
        guard.update_and_save(|config| match channel.as_str() {
            ChannelKind::WECHAT => config.wechat.as_mut().is_some_and(|c| {
                c.is_enabled = enabled;
                true
            }),
            ChannelKind::DINGTALK => config.dingtalk.as_mut().is_some_and(|c| {
                c.is_enabled = enabled;
                true
            }),
            ChannelKind::FEISHU => config.feishu.as_mut().is_some_and(|c| {
                c.is_enabled = enabled;
                true
            }),
            _ => false,
        });
    }

    /// 测试指定平台连接。
    pub async fn test(&self, channel: ChannelKind) -> Result<(), ChannelError> {
        match self.manager.get_adapter(&channel) {
            Some(adapter) => adapter.test_connection().await,
            None => Err(ChannelError::Config(format!(
                "platform {channel} not registered"
            ))),
        }
    }

    /// 平台适配器（供 downcast 平台特有方法）。
    pub fn adapter(
        &self,
        channel: ChannelKind,
    ) -> Option<Arc<dyn ava_channel::adapter::ChannelAdapter>> {
        self.manager.get_adapter(&channel)
    }

    /// 持久化微信扫码登录返回的会话信息（base_url / ilink_user_id）到 channels.json。
    ///
    /// 登录会话可能被分配到区域主机（非默认 `ilinkai.weixin.qq.com`），
    /// 不持久化会导致重启后轮询错误主机、消息静默丢失。
    pub fn persist_wechat_login(&self, base_url: Option<&str>, ilink_user_id: Option<&str>) {
        let mut guard = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 读取、分区检查与落盘同锁完成，避免座位切换时写入他人分区。
        let updated = guard.update_and_save(|config| {
            let Some(c) = config.wechat.as_mut() else {
                return false;
            };
            if let Some(base_url) = base_url.filter(|s| !s.is_empty()) {
                c.base_url = Some(base_url.to_string());
            }
            if let Some(user_id) = ilink_user_id.filter(|s| !s.is_empty()) {
                c.ilink_user_id = Some(user_id.to_string());
            }
            true
        });
        if !updated {
            tracing::warn!("channels: persist wechat login skipped (未配置或落盘失败)");
        }
    }
}

/// `ChannelSink` 端口实现：Agent 工具/上层调用，把出站消息投递到目标渠道。
///
/// 经 `ChannelBus.publish_outbound` 入队，由运行时 `deliver_outbound` 依据能力
/// 选回复策略发送（飞书/钉钉卡片流式、微信 typing+文本）。返回回执。
/// 出站消息不单独落盘——与入站一致，由会话引擎写入统一会话 transcript。
impl ChannelSink for ChannelService {
    fn send(
        &self,
        out: OutboundMessage,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<SendReceipt, ChannelError>> + Send + '_>,
    > {
        Box::pin(async move {
            let receipt = SendReceipt {
                channel: out.channel.clone(),
                account_id: out.account_id.clone(),
                outbound_id: out.id.clone(),
                external_message_id: None,
                sent_at: chrono::Utc::now(),
                raw: None,
            };
            self.bus.publish_outbound(out);
            Ok(receipt)
        })
    }
}

/// `ChannelRouter` 实现：把归一化入站消息路由到会话引擎。
///
/// 职责链：鉴权（allowlist）→ 群聊 @ 提及/指令前缀判定 → 会话绑定（复用或创建）→
/// 登记来源身份（出站分发）→ 把消息发送给会话引擎。
struct ChannelServiceRouter {
    sessions: Arc<OnceLock<Arc<SessionService>>>,
    bindings: Arc<Mutex<PartitionBindings>>,
    /// 数据根目录（未登录时入站会话分区回退公共根）。
    data_dir: std::path::PathBuf,
    /// 当前座位槽（P5）：入站会话归属座位分区。
    seat: Arc<SeatSlot>,
    /// 出站分发器（与 ChannelService 共享同一实例）。
    router: Arc<DeliveryRouter>,
    config: Arc<Mutex<PartitionConfig>>,
    bus: Arc<ChannelBus>,
    events: broadcast::Sender<serde_json::Value>,
    /// IM 入站广播（butler ImInboundSource 订阅）。
    im_inbound: broadcast::Sender<InboundMessage>,
    active_workspace: Arc<RwLock<Option<String>>>,
}

impl ChannelRouter for ChannelServiceRouter {
    fn dispatch_inbound(
        &self,
        msg: InboundMessage,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        // IM 入站广播（P2 ImInboundSource）：入口广播原始消息，鉴权/过滤交给
        // 订阅方自行判断；广播失败（无订阅者）静默忽略。
        let _ = self.im_inbound.send(msg.clone());
        Box::pin(async move {
            let Some(sessions) = self.sessions.get() else {
                tracing::warn!("channels: sessions not attached, dropping inbound");
                return;
            };
            let config = {
                let mut config_guard = self
                    .config
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                config_guard.ensure_partition();
                config_guard.config.clone()
            };
            let channel_name = msg.channel.as_str();

            // 1) allowlist 鉴权：仅允许白名单发送者触发。
            if !is_allowed(&msg.sender.id, &config.allowlist) {
                tracing::debug!(
                    sender = %msg.sender.id,
                    %channel_name,
                    "channels: inbound blocked by allowlist"
                );
                return;
            }

            // 2) 群聊 @ 提及 / 指令前缀判定。
            let is_group = msg.conversation_kind == ava_channel::model::ConversationKind::Group;
            let bot_mentions = extract_bot_mentions(channel_name, &msg.raw);
            let decision = should_process_in_group(
                is_group,
                &msg.content,
                &bot_mentions,
                config.require_mention,
                config.command_prefix.as_deref(),
            );
            if decision == FilterDecision::Ignore {
                tracing::debug!(
                    %channel_name,
                    conv = %msg.external_conversation_id,
                    "channels: inbound ignored (group no mention)"
                );
                return;
            }

            // 3) 斜杠命令拦截（在会话绑定与引擎注入之前本地处理，不经过 LLM）。
            //    `/new`、`/help` 等命令直接回复渠道端；未知 `/xxx` 也拦截提示。
            if let Some(reply) = self.handle_channel_command(sessions, &msg).await {
                self.bus.publish_outbound(OutboundMessage::text(
                    msg.channel.clone(),
                    msg.account_id.clone(),
                    msg.external_conversation_id.clone(),
                    reply,
                ));
                return;
            }

            // 4) 会话绑定：复用已有会话，否则创建（归属当前激活工作空间）。
            let session_key = msg.conversation_key().as_session_key();
            let active_workspace = self.active_workspace.read().await.clone();
            let session_id = {
                let mut bindings = self
                    .bindings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                bindings.get(&session_key)
            };
            let is_new_session = session_id.is_none();
            let session_id = match session_id {
                Some(id) => id,
                None => {
                    // 自动建会话。ChannelInfo 不做创建期注入：绑定落盘后由句柄
                    // 装配期（restore_scope_and_tools）按会话 id 反查重建，创建与
                    // 重启水合同源（绑定文件为单一事实源）。
                    match sessions
                        .create(
                            &self.session_partition(),
                            active_workspace.as_deref(),
                            channel_name,
                        )
                        .await
                    {
                        Ok(info) => {
                            let id = info.id.clone();
                            self.bindings
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .bind(&session_key, &info.id);
                            // 绑定已落盘：废弃创建期预装配的句柄（装配时绑定未写，
                            // 工具面缺 ChannelInfo），首条消息走水合路径按绑定重建。
                            sessions.drop_run_handle(&id);
                            // 标题复用桌面端逻辑：保持默认「新会话」，首条入站消息经
                            // `sessions.send` 内的 `title_from` 自动命名（见 sessions.rs）。
                            id
                        }
                        Err(e) => {
                            tracing::warn!(%e, "channels: create session failed");
                            return;
                        }
                    }
                }
            };

            // 5) 新建渠道会话 → 广播 sessions_changed，桌面端刷新侧边栏。
            if is_new_session {
                let _ = self.events.send(json!({
                    "type": "sessions_changed",
                    "session_id": session_id,
                    "session_type": channel_name,
                }));
            }

            // 6) 登记来源身份并确保出站分发任务在跑（attach 内同步完成订阅，
            //    必须先于 submit —— 先订阅后提交，杜绝首批事件丢失）。
            self.router
                .attach(
                    &session_id,
                    MessageOrigin::Channel {
                        channel: msg.channel.clone(),
                        target_id: msg.external_conversation_id.clone(),
                        reply_to_message_id: msg.external_message_id.clone().into(),
                    },
                )
                .await;

            // 7) 注入会话引擎：正文纯净入会话；渠道上下文（渠道/会话形态/发送者/
            //    提及映射）单独作为 is_meta user message 注入轮首——模型可见、
            //    前端不渲染（会话 transcript 不被元信息污染）。命令与 @ 提及判定
            //    已在上方用原始 content 完成。忙时该消息不可插话（send 失败回执渠道端）。
            let kind_label = if is_group { "群聊" } else { "私聊" };
            let channel_label = match channel_name {
                "feishu" => "飞书",
                "dingtalk" => "钉钉",
                "wechat" => "微信",
                other => other,
            };
            let sender_label = msg
                .sender
                .display_name
                .as_deref()
                .filter(|n| !n.is_empty())
                .map(|n| format!("{n} ({})", msg.sender.id))
                .unwrap_or_else(|| msg.sender.id.clone());
            let mut meta = format!("[来自{channel_label}·{kind_label}·发送者：{sender_label}]");
            if let Some(notes) = &msg.mention_notes {
                meta.push_str(notes);
            }
            // 渠道媒体附件（适配器已下载到本地）→ 引擎输入附件块：
            // image/* 多模态图片，其余转 File 块（见 build_user_blocks）。
            let attachments: Vec<AttachmentInput> = msg
                .attachments
                .iter()
                .filter_map(|a| {
                    let path = a.local_path.as_deref()?.to_string();
                    let name = a
                        .name
                        .clone()
                        .or_else(|| {
                            std::path::Path::new(&path)
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                        })
                        .unwrap_or_else(|| "attachment".to_string());
                    let mime = a.mime_type.clone().unwrap_or_else(|| match a.kind {
                        AttachmentKind::Image => "image/png".to_string(),
                        _ => "application/octet-stream".to_string(),
                    });
                    Some(AttachmentInput {
                        name,
                        path,
                        r#type: mime,
                    })
                })
                .collect();
            // 附件临时文件路径先行收集（send 会 move attachments），提交后
            // 延迟清理，避免污染系统临时目录。
            tracing::info!(
                channel = %channel_name,
                inbound_attachments = msg.attachments.len(),
                resolved = attachments.len(),
                "channels: inbound media attachments resolved"
            );
            let media_paths: Vec<String> = attachments.iter().map(|a| a.path.clone()).collect();
            if let Err(e) = sessions
                .send(
                    &self.session_partition(),
                    &session_id,
                    msg.content,
                    None,
                    None,
                    None,
                    attachments,
                    vec![],
                    Some(meta),
                    false,
                )
                .await
            {
                // send 失败回执渠道端（忙拒绝为主场景）；错误细节仅留日志，
                // 不向渠道泄露内部信息。
                tracing::warn!(%e, "channels: session send failed");
                self.bus.publish_outbound(OutboundMessage::text(
                    msg.channel.clone(),
                    msg.account_id.clone(),
                    msg.external_conversation_id.clone(),
                    CHANNEL_SEND_FAILURE_TEXT,
                ));
            }
            if !media_paths.is_empty() {
                tokio::spawn(async move {
                    // 延迟 10 分钟：覆盖 build_user_blocks 同步读盘 + 引擎重试裕量。
                    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                    for p in media_paths {
                        let _ = std::fs::remove_file(p);
                    }
                });
            }

            // 8) 广播 session_update：非当前会话也能感知新消息（桌面端刷新列表/未读）。
            let _ = self.events.send(json!({
                "type": "session_update",
                "session_id": session_id,
                "session_type": channel_name,
            }));
        })
    }
}

/// `/help` 命令回复内容。
const CHANNEL_HELP_TEXT: &str = "/new 开启新会话（清空本聊天上下文）\n/help 显示帮助";

/// `sessions.send` 失败的渠道回执文案：忙拒绝为主场景（渠道 meta 经 context
/// 注入，忙时不可插话恒 Err）；所有 send Err 统一回执，错误细节仅留日志。
const CHANNEL_SEND_FAILURE_TEXT: &str = "消息未送达：会话正忙或处理失败，请稍后重试";

impl ChannelServiceRouter {
    /// 入站会话归属分区（P5）：当前座位分区，未登录回退公共根。
    fn session_partition(&self) -> UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 斜杠命令拦截：识别 `/new`、`/help` 等命令并本地处理。
    ///
    /// 返回 `Some(回复文本)` 表示消息已被命令消费（含未知命令提示），调用方应
    /// 直接经出站总线回复渠道端且**不再注入引擎**；返回 `None` 表示普通消息，
    /// 继续走会话绑定与引擎路由。
    async fn handle_channel_command(
        &self,
        sessions: &Arc<SessionService>,
        msg: &InboundMessage,
    ) -> Option<String> {
        // 群聊正文带提及占位符前缀（如 `@_user_1 /new`）：先剥离首部 @提及，
        // 使 `parse_command` 能识别真正的斜杠命令；单聊无提及，原样解析。
        let mentions = extract_bot_mentions(msg.channel.as_str(), &msg.raw);
        let content = strip_leading_mentions(&msg.content, &mentions);
        let cmd = parse_command(&content)?;
        tracing::info!(
            name = %cmd.name,
            conv = %msg.external_conversation_id,
            "channels: slash command"
        );
        match cmd.name.as_str() {
            "new" => self.cmd_new(sessions, msg).await,
            "help" => Some(CHANNEL_HELP_TEXT.to_string()),
            name => Some(format!("❓ 未知命令 /{name}，发送 /help 查看可用命令")),
        }
    }

    /// `/new`：中断旧会话回合 → 解除渠道绑定 → 新建会话并重新绑定。
    ///
    /// 语义（中断当前任务并开启新会话）：
    /// 旧会话文件保留（可回看历史），仅解除本渠道会话键的绑定，让后续消息进入新会话。
    async fn cmd_new(
        &self,
        sessions: &Arc<SessionService>,
        msg: &InboundMessage,
    ) -> Option<String> {
        let session_key = msg.conversation_key().as_session_key();
        let channel_name = msg.channel.as_str();
        let active_workspace = self.active_workspace.read().await.clone();

        // 1) 已有绑定：中断进行中的回合并解除绑定。
        let old_id = {
            let mut bindings = self
                .bindings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            bindings.get(&session_key)
        };
        if let Some(old) = old_id {
            if let Err(e) = sessions.interrupt(&self.session_partition(), &old).await {
                tracing::debug!(%e, session = %old, "channels: /new interrupt old session failed");
            }
            self.bindings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .unbind(&session_key);
            // 注销旧会话的出站分发（来源身份 + 常驻监听任务）。
            self.router.detach(&old);
        }

        // 2) 新建会话并绑定（归属当前激活工作空间）。ChannelInfo 同样不在此注入，
        //    绑定落盘后由句柄装配期按会话 id 反查重建（与 dispatch_inbound 同源）。
        let info = match sessions
            .create(
                &self.session_partition(),
                active_workspace.as_deref(),
                channel_name,
            )
            .await
        {
            Ok(info) => info,
            Err(e) => {
                tracing::warn!(%e, "channels: /new create session failed");
                return None;
            }
        };
        let new_id = info.id;
        self.bindings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .bind(&session_key, &new_id);
        // 绑定已落盘：废弃创建期预装配的句柄，首条消息走水合路径按绑定重建
        // 工具面（同 dispatch_inbound）。
        sessions.drop_run_handle(&new_id);

        // 3) 广播 sessions_changed，桌面端侧边栏即时刷新。
        let _ = self.events.send(json!({
            "type": "sessions_changed",
            "session_id": new_id,
            "session_type": channel_name,
        }));
        Some("✅ 已开启新会话，可以开始新的话题".to_string())
    }
}

/// 渠道状态摘要（供前端列表展示）。
///
/// `connectionState` 为面向前端的连接态（状态点渲染）：
/// `connected`（绿）/ `reauth_required`（黄，凭证失效）/ `pending`（蓝，已注册启用但
/// WS 尚未建连，待生效）/ `paused`（灰，已暂停）/ `not_configured`（灰，未配置）。
/// 飞书经适配器认证失败计数与 WS 连接态判定，其余平台按启停推导。
pub fn channel_status(service: &ChannelService, channel: ChannelKind) -> serde_json::Value {
    let adapter = service.adapter(channel.clone());
    let caps = adapter.as_ref().map(|a| a.capabilities());
    let enabled = match channel.as_str() {
        ChannelKind::WECHAT => service
            .config()
            .wechat
            .as_ref()
            .map(|c| c.is_enabled)
            .unwrap_or(false),
        ChannelKind::DINGTALK => service
            .config()
            .dingtalk
            .as_ref()
            .map(|c| c.is_enabled)
            .unwrap_or(false),
        ChannelKind::FEISHU => service
            .config()
            .feishu
            .as_ref()
            .map(|c| c.is_enabled)
            .unwrap_or(false),
        _ => false,
    };
    let registered = adapter.is_some();
    let connection_state = if !registered {
        "not_configured"
    } else if !enabled {
        "paused"
    } else if channel.as_str() == ChannelKind::FEISHU {
        // 飞书特有：适配器连续认证失败达到阈值 → 需重新授权；
        // 已注册启用但 WS 尚未建连 → 待生效（非报错，等待长连接建立）。
        let feishu = adapter
            .as_ref()
            .and_then(|a| a.as_any().downcast_ref::<FeishuAdapter>());
        if feishu.is_some_and(FeishuAdapter::is_auth_failed) {
            "reauth_required"
        } else if feishu.is_some_and(|f| !f.is_ws_connected()) {
            "pending"
        } else {
            "connected"
        }
    } else {
        "connected"
    };
    serde_json::json!({
        "channel": channel.as_str(),
        "enabled": enabled,
        "registered": registered,
        "connectionState": connection_state,
        "capabilities": caps.map(|c| serde_json::to_value(c).unwrap_or_default()),
    })
}

/// 便捷：把渠道配置结构转为 JSON（供 handler 返回）。
///
/// **安全**：仅返回非敏感字段（开关 / app_id / client_id / base_url），
/// 敏感凭据（token / app_secret / client_secret）一律以 `hasSecret` 布尔位指示，
/// 不返回明文。前端据此显示「已配置」状态而非回显密钥。
pub fn config_to_json(config: &ChannelConfigFile, secrets: &ChannelSecrets) -> serde_json::Value {
    let wechat = config.wechat.as_ref().map(|c| {
        json!({
            "isEnabled": c.is_enabled,
            "baseUrl": c.base_url,
            "hasToken": c.token.as_ref().is_some_and(|t| !t.is_empty()),
        })
    });
    let dingtalk = config.dingtalk.as_ref().map(|c| {
        json!({
            "clientId": c.client_id,
            "isEnabled": c.is_enabled,
            "hasClientSecret": !secrets.dingtalk_client_secret.is_empty()
                || c.client_secret.as_deref().is_some_and(|s| !s.is_empty()),
        })
    });
    let feishu = config.feishu.as_ref().map(|c| {
        json!({
            "appId": c.app_id,
            "isEnabled": c.is_enabled,
            "hasAppSecret": !secrets.feishu_app_secret.is_empty()
                || c.app_secret.as_deref().is_some_and(|s| !s.is_empty()),
        })
    });
    json!({
        "wechat": wechat,
        "dingtalk": dingtalk,
        "feishu": feishu,
        "allowlist": config.allowlist,
        "requireMention": config.require_mention,
        "commandPrefix": config.command_prefix,
    })
}

#[cfg(test)]
#[path = "channels_tests.rs"]
mod tests;
