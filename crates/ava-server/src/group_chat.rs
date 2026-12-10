//! 实例侧群聊中枢（多实例群聊，ava_square 为聊天服务端）。
//!
//! 消费 [`SquareBusClient`] 事件并维护本地镜像（[`GroupStore`]）：
//! - 群消息（`chat.group.{id}`）：按 `payload.id` 幂等去重后落镜像、计未读、
//!   推送前端 `group_message` 事件；
//! - 群事件（`chat.group.event.{id}`）：成员加入/离开/解散等更新镜像；
//! - 邀请（`chat.message.{me}` 的 `group.invitation`，含离线邮箱补投）：
//!   更新镜像状态并推送 `group_invitation`。
//!
//! 连接建立/重连后自动对账：REST 同步群目录 + 邮箱补拉 + 已加入群历史补齐。
//! 发言/建群/入群等操作统一经本服务发布到 square（single 通道全广播）。
//!
//! 群镜像按用户分区落磁盘（`<分区根>/groups/`，见 [`UserPartition::groups`]）；
//! square 总线/会话链路仍绑定「座位」分区（登录/切号前为公共根），过渡期由
//! [`GroupChatService::seat`] 解析。

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex};

use ava_harness::agents::{MemberKind, MemberSpec, MultiAgentHost};
use ava_harness::transcript::UserPartition;

use crate::group_store::{GroupMirror, GroupStore, MirrorMember};
use crate::seat::SeatSlot;
use crate::square_bus::{envelope_of, BusEvent, SquareBusClient};

/// 群聊回复策略。
pub const POLICY_MENTION_ONLY: &str = "mention_only";
pub const POLICY_SMART: &str = "smart";
pub const POLICY_MUTE: &str = "mute";

/// 历史补齐每群拉取条数。
const HISTORY_CATCHUP_LIMIT: u32 = 50;
/// 群成员上限（含自己）：建群时校验，防止超大群拖垮唤起与镜像。
pub const MAX_GROUP_MEMBERS: usize = 50;

/// 唤起去抖窗口：消息到达后等待该时长合批（见设计 §5.2）。
const WAKEUP_DEBOUNCE: Duration = Duration::from_secs(3);
/// 单群限速：滑动窗口内最多唤起轮数。
const WAKEUP_MAX_TURNS_PER_WINDOW: usize = 4;
/// 限速滑动窗口时长。
const WAKEUP_WINDOW: Duration = Duration::from_secs(600);
/// mentions 归一化时回溯的群消息条数（`reply_to` 反查被回复者）。
const MENTION_LOOKBACK: usize = 200;

/// 正文 mentions 归一化：把模型写在正文里的 `@成员` 解析为成员 id。
///
/// 发言是群内唯一的唤起信号：模型常只在正文写 `@张三` 而 `mentions` 留空，
/// 或填了 id 但正文用显示名。此处统一收敛为去重后的合法成员 id 集合：
/// - token 形态 `@名字(agent_id=<id>)`（前端渲染格式）直接取 id；
/// - 裸名 `@名字` 按镜像成员显示名匹配（长名优先，避免「张三」抢先命中
///   「张三丰」；`@` 前须为行首或非单词/非 `@` 字符，避开邮箱与连写误判）；
/// - 与模型显式传入的 `mentions` 取并集，仅保留群内合法成员 id；
/// - `reply_to` 命中群消息时补入被回复者 id（回复即唤起对方）。
fn resolve_mentions(
    content: &str,
    provided: &[String],
    reply_to: Option<&str>,
    members: &[MirrorMember],
    history: &[Value],
) -> Vec<String> {
    fn push(out: &mut Vec<String>, members: &[MirrorMember], id: &str) {
        if members.iter().any(|m| m.peer_id == id) && !out.iter().any(|x| x == id) {
            out.push(id.to_string());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for id in provided {
        push(&mut out, members, id);
    }
    // 1) token 形态（名字可能含空格等，按整串精确匹配）。
    for m in members {
        if m.name.is_empty() || m.peer_id.is_empty() {
            continue;
        }
        if content.contains(&format!("@{}(agent_id={})", m.name, m.peer_id)) {
            push(&mut out, members, &m.peer_id);
        }
    }
    // 2) 裸名（长名优先，命中即止）。
    let mut by_len: Vec<&MirrorMember> = members
        .iter()
        .filter(|m| !m.name.is_empty() && !m.peer_id.is_empty())
        .collect();
    by_len.sort_by_key(|m| std::cmp::Reverse(m.name.chars().count()));
    for (idx, _) in content.match_indices('@') {
        let prev_word = content[..idx]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@');
        if prev_word {
            continue;
        }
        let rest = &content[idx + 1..];
        let Some(member) = by_len.iter().find(|m| rest.starts_with(&m.name)) else {
            continue;
        };
        // token 形态交给第 1 步（id 精确，不按名字猜）。
        if rest[member.name.len()..].starts_with("(agent_id=") {
            continue;
        }
        push(&mut out, members, &member.peer_id);
    }
    // 3) 回复对象（消息 id → 发送者 id）。
    if let Some(reply_id) = reply_to {
        if let Some(sender) = history
            .iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(reply_id))
            .and_then(|m| m.get("sender_id").and_then(Value::as_str))
        {
            push(&mut out, members, sender);
        }
    }
    out
}

/// 分区键控的群镜像存储缓存（key = uid，`None` = 公共根）。
type StoreCache = RwLock<HashMap<Option<Arc<str>>, Arc<GroupStore>>>;

/// 群聊服务（实例全局单例）。
pub struct GroupChatService {
    /// 数据根目录（公共根解析用；未登录时座位回退公共根）。
    data_dir: PathBuf,
    /// 当前座位槽（P5）：会话链路按座位分区，未登录回退公共根。
    seat: Arc<SeatSlot>,
    /// 按用户分区惰性打开的群镜像存储（键控缓存，避免每请求重建索引）。
    stores: StoreCache,
    bus: SquareBusClient,
    square: ava_toolkit::SquareClient,
    agent_id: String,
    agent_name: String,
    /// 前端事件广播（复用渠道 `/ws/events` 流，`type` 前缀 `group_*`）。
    frontend_tx: broadcast::Sender<Value>,
    /// 各群已见消息 id（内存去重集；镜像文件是权威）。
    seen: Mutex<HashMap<String, HashSet<String>>>,
    /// 会话服务（attach 注入；群成员会话装配用：create_with_tools）。
    sessions: OnceLock<Arc<crate::sessions::SessionService>>,
    /// 成员唤起端口（S6b/A-6：唤起链路走 MultiAgentHost，不直连会话门面）。
    host: OnceLock<Arc<dyn MultiAgentHost>>,
    /// 自身弱引用（record_message 从 &self spawn 任务时升级）。
    self_weak: OnceLock<Weak<GroupChatService>>,
    /// AgentPerceiver 各群状态（待合批消息 / 运行标记 / 限速窗口）。
    wakeup: Mutex<HashMap<String, WakeupState>>,
    /// 本实例注册卡片提供者（`set_self_card` 注入；总线上线时补注册用）。
    /// 每次注册现取，使登录用户等动态字段无需重启即可刷新。
    self_card: std::sync::Mutex<Option<(SelfCardProvider, u16)>>,
    /// 重新注册请求通道（身份变更时触发；串行消费避免并发乱序写入旧身份）。
    reregister_tx: tokio::sync::mpsc::UnboundedSender<()>,
    /// 重新注册接收端（`start` 时取出交由后台任务串行消费）。
    reregister_rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<()>>>,
}

/// 本实例卡片提供者：返回序列化后的 AgentCard。
pub type SelfCardProvider = Arc<dyn Fn() -> Value + Send + Sync>;

/// 单群唤起状态。
#[derive(Default)]
struct WakeupState {
    /// 去抖窗口内待处理的消息批次。
    pending: Vec<Value>,
    /// 是否已有唤起任务在运行/等待（保证单群串行）。
    running: bool,
    /// 限速滑动窗口内的唤起时刻。
    turns: Vec<Instant>,
}

impl GroupChatService {
    /// 创建服务（不启动事件消费；由 [`Self::start`] 拉起后台任务）。
    pub fn new(
        data_dir: &std::path::Path,
        registry_url: &str,
        websocket_key: &str,
        agent_id: &str,
        agent_name: &str,
        frontend_tx: broadcast::Sender<Value>,
        seat: Arc<SeatSlot>,
    ) -> Arc<Self> {
        // 广场注册令牌（REST 注册面与 WS 握手共用同一密钥）。
        let agent_token = crate::app_settings::square_agent_token(data_dir);
        let bus = SquareBusClient::start(registry_url, agent_id, websocket_key, &agent_token);
        let (reregister_tx, reregister_rx) = tokio::sync::mpsc::unbounded_channel();
        let service = Self {
            data_dir: data_dir.to_path_buf(),
            seat,
            stores: RwLock::new(HashMap::new()),
            bus,
            square: ava_toolkit::SquareClient::new(registry_url.to_string(), agent_token),
            agent_id: agent_id.to_string(),
            agent_name: agent_name.to_string(),
            frontend_tx,
            seen: Mutex::new(HashMap::new()),
            sessions: OnceLock::new(),
            host: OnceLock::new(),
            self_weak: OnceLock::new(),
            wakeup: Mutex::new(HashMap::new()),
            self_card: std::sync::Mutex::new(None),
            reregister_tx,
            reregister_rx: std::sync::Mutex::new(Some(reregister_rx)),
        };
        Arc::new(service)
    }

    /// 注入本实例卡片提供者（`register_on_start` 时由宿主装配；每次总线上线
    /// 以及身份变更时调用提供者现取卡片，经 square `/square/v1/register`
    /// 幂等补注册，刷新 peers 注册表、成员显示名与登录用户信息）。
    pub fn set_self_card(&self, provider: SelfCardProvider, port: u16) {
        *self
            .self_card
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((provider, port));
    }

    /// 请求按当前状态重新注册一次（登录/登出/资料变更后调用）。
    ///
    /// 仅入队，由 `start` 拉起的串行任务执行 upsert；peer id 保持不变。
    pub fn request_reregister(&self) {
        let _ = self.reregister_tx.send(());
    }

    /// 按当前卡片提供者注册一次（提供者未注入时跳过）。
    async fn register_self_now(&self) {
        let entry = self
            .self_card
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|(provider, port)| (provider(), *port));
        if let Some((card, port)) = entry {
            if card.is_null() {
                return;
            }
            if let Err(e) = self.square.register_self(&self.agent_id, card, port).await {
                tracing::warn!(agent_id = %self.agent_id, error = %e, "square self register failed");
            }
        }
    }

    /// 注入会话服务（群成员会话装配与唤起依赖；须在 start 前调用）。
    ///
    /// 同时向 SessionService 回填本服务弱引用（重启恢复群会话工具集用，
    /// 见 `SessionService::restore_scope_and_tools`）。唤起链路经
    /// `MultiAgentHost` 端口（S6b/A-6），不直连会话门面。
    pub fn attach_sessions(self: &Arc<Self>, sessions: Arc<crate::sessions::SessionService>) {
        sessions.set_group_chat(Arc::downgrade(self));
        let _ = self
            .host
            .set(std::sync::Arc::clone(&sessions) as Arc<dyn MultiAgentHost>);
        let _ = self.sessions.set(sessions);
    }

    /// 启动后台消费：总线事件流 + 连接状态对账。
    pub fn start(self: &Arc<Self>) {
        // 记录自身弱引用（唤起任务经此升级 Arc）。
        let _ = self.self_weak.set(Arc::downgrade(self));

        // 订阅本实例私信 topic（邀请投递通道）。
        let bus = self.bus.clone();
        let private_topic = format!("chat.message.{}", self.agent_id);
        tokio::spawn(async move {
            let _ = bus.subscribe(vec![private_topic]).await;
        });

        // 身份变更触发的重新注册：独立串行任务消费，天然保证 upsert 顺序
        // （并发直写可能让旧身份卡片后到并覆盖新身份）。
        if let Some(mut rx) = self
            .reregister_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let service = Arc::clone(self);
            tokio::spawn(async move {
                while rx.recv().await.is_some() {
                    service.register_self_now().await;
                }
            });
        }

        // 总线事件消费。
        let mut events = self.bus.subscribe_events();
        let service = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => service.handle_bus_event(&event).await,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(skipped = n, "group chat bus events lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });

        // 连接状态对账：每次上线同步群目录 + 邮箱 + 历史。
        let mut status = self.bus_status_watch();
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut was_connected = false;
            loop {
                if status.changed().await.is_err() {
                    return;
                }
                let connected = *status.borrow();
                if connected && !was_connected {
                    service.sync_on_connect().await;
                }
                was_connected = connected;
            }
        });
    }

    fn bus_status_watch(&self) -> tokio::sync::watch::Receiver<bool> {
        // SquareBusClient 未直接暴露 watch；以轮询 subscribe_events 外的
        // 状态快照代替：此处借 pub(crate) 访问器拿 watch。
        self.bus.status_receiver()
    }

    pub fn bus(&self) -> &SquareBusClient {
        &self.bus
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// 分区对应的群镜像存储（按键控缓存惰性打开，key = uid，`None` = 公共根）。
    ///
    /// 注意传分区根而非 [`UserPartition::groups`]：`GroupStore::open` 内部再
    /// `join("groups")`。
    pub fn store_in(&self, partition: &UserPartition) -> Arc<GroupStore> {
        let key: Option<Arc<str>> = partition.uid().map(Arc::from);
        {
            let stores = self
                .stores
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(store) = stores.get(&key) {
                return Arc::clone(store);
            }
        }
        let mut stores = self
            .stores
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 双检：并发首次打开只保留一个实例（两个实例各自持索引会丢更新）。
        Arc::clone(
            stores
                .entry(key)
                .or_insert_with(|| Arc::new(GroupStore::open(partition.root()))),
        )
    }

    /// 当前座位分区（P5）：未登录（座位槽为空）回退公共根。
    pub(crate) fn seat(&self) -> UserPartition {
        self.seat
            .current()
            .map(|seat| seat.partition().clone())
            .unwrap_or_else(|| UserPartition::public(&self.data_dir))
    }

    /// 内部总线/会话链路使用的座位存储。
    pub(crate) fn seat_store(&self) -> Arc<GroupStore> {
        self.store_in(&self.seat())
    }

    /// 广场 REST 客户端访问器（群工具上传/下载资源用）。
    pub fn square_ref(&self) -> &ava_toolkit::SquareClient {
        &self.square
    }

    // ── 查询 ────────────────────────────────────────────────────────────────

    /// 我的群列表（镜像快照；含待处理邀请）。
    pub fn list_groups(&self, partition: &UserPartition) -> Vec<GroupMirror> {
        self.store_in(partition).list()
    }

    /// 群消息镜像（时间升序；`before_id` 分页）。
    pub fn messages(
        &self,
        partition: &UserPartition,
        group_id: &str,
        limit: usize,
        before_id: Option<&str>,
    ) -> Vec<Value> {
        self.store_in(partition)
            .read_messages(group_id, limit, before_id)
    }

    /// 标记群已读（未读清零 + 记录 last_read），返回更新后镜像。
    pub fn mark_read(&self, partition: &UserPartition, group_id: &str) -> Option<GroupMirror> {
        let store = self.store_in(partition);
        let last = store
            .read_messages(group_id, 1, None)
            .pop()
            .and_then(|m| m.get("id").and_then(Value::as_str).map(str::to_string));
        if !store.update(group_id, |g| {
            g.unread = 0;
            g.last_read_id = last.clone();
        }) {
            return None;
        }
        store.get(group_id)
    }

    /// 设置本实例在该群的回复策略。
    pub fn set_policy(
        &self,
        partition: &UserPartition,
        group_id: &str,
        policy: &str,
    ) -> Result<GroupMirror, String> {
        if !matches!(policy, POLICY_MENTION_ONLY | POLICY_SMART | POLICY_MUTE) {
            return Err(format!("unknown policy: {policy}"));
        }
        let store = self.store_in(partition);
        if !store.update(group_id, |g| g.policy = policy.to_string()) {
            return Err(format!("group '{group_id}' not found"));
        }
        store
            .get(group_id)
            .ok_or_else(|| "group vanished".to_string())
    }

    /// 成员清单（回源 square 群目录刷新镜像后返回）。
    pub async fn members(
        &self,
        partition: &UserPartition,
        group_id: &str,
    ) -> Result<GroupMirror, String> {
        let group = self.square.get_group(group_id).await?;
        let Some(group) = group else {
            return Err(format!("group '{group_id}' not found on square"));
        };
        let fresh = GroupMirror::from_square_group(&group, &self.agent_id)
            .ok_or("malformed square group")?;
        let store = self.store_in(partition);
        // 保留本地未读/策略，仅同步成员与元数据。
        let (unread, last_read_id, policy) = match store.get(group_id) {
            Some(g) => (g.unread, g.last_read_id, g.policy),
            None => (0, None, POLICY_MENTION_ONLY.to_string()),
        };
        let mut mirror = fresh;
        mirror.unread = unread;
        mirror.last_read_id = last_read_id;
        mirror.policy = policy;
        store.upsert(mirror.clone());
        Ok(mirror)
    }

    // ── 操作（发布到 square）────────────────────────────────────────────────

    /// 建群：REST 建目录 + 逐成员发邀请事件 + 本地镜像 + 订阅群 topic。
    pub async fn create_group(
        &self,
        partition: &UserPartition,
        name: &str,
        member_instance_ids: &[String],
    ) -> Result<GroupMirror, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("group name is required".to_string());
        }
        let members: Vec<String> = member_instance_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != &self.agent_id)
            .collect();
        // 成员上限（含自己）在发布到 square 前拦截，避免超大群建立后才失败。
        if members.len() + 1 > MAX_GROUP_MEMBERS {
            return Err(format!(
                "group member limit exceeded: at most {MAX_GROUP_MEMBERS} members \
                 (including yourself), got {}",
                members.len() + 1
            ));
        }

        let body = self
            .square
            .create_group(None, name, &self.agent_id, &members)
            .await?;
        if body.get("error").is_some() {
            return Err(body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("create group failed")
                .to_string());
        }
        let group = body
            .get("group")
            .cloned()
            .ok_or_else(|| "create group: missing group".to_string())?;
        let group_id = group
            .get("id")
            .and_then(Value::as_str)
            .ok_or("create group: missing id")?
            .to_string();

        // 邀请事件（离线成员由 square 邮箱兜底投递；square 侧事件同步成员索引）。
        for member_id in &members {
            let _ = self
                .bus
                .publish(
                    &format!("chat.message.{member_id}"),
                    json!({
                        "event_type": "group.invitation",
                        "payload": {
                            "group_id": group_id,
                            "group_name": name,
                            "inviter_id": self.agent_id,
                            "inviter_name": self.agent_name,
                        }
                    }),
                )
                .await;
        }
        // 系统消息：建群记录。
        let _ = self
            .send_message(
                partition,
                &group_id,
                "system",
                &format!("{name} 群聊已创建"),
                &[],
                None,
                &[],
            )
            .await;

        self.bus
            .subscribe(vec![
                format!("chat.group.{group_id}"),
                format!("chat.group.event.{group_id}"),
            ])
            .await
            .map_err(|e| format!("subscribe failed: {e}"))?;

        let mirror = GroupMirror::from_square_group(&group, &self.agent_id)
            .ok_or("create group: malformed group")?;
        self.store_in(partition).upsert(mirror.clone());
        self.emit(json!({ "type": "groups_changed" }));
        Ok(mirror)
    }

    /// 追加成员（仅群主）：square upsert Invited 成员 + 逐成员发邀请事件 + 回源刷新镜像。
    ///
    /// 与建群邀请同链路：被邀请实例经 `chat.message.{me}` 收到 `group.invitation`
    /// （离线由 square 邮箱兜底），弹出「邀请待处理」；接受后广播加入事件闭环。
    pub async fn add_members(
        &self,
        partition: &UserPartition,
        group_id: &str,
        member_instance_ids: &[String],
    ) -> Result<GroupMirror, String> {
        let mirror = self
            .store_in(partition)
            .get(group_id)
            .ok_or_else(|| format!("group '{group_id}' not found"))?;
        if mirror.my_status != "Joined" {
            return Err("join the group before inviting members".to_string());
        }
        if mirror.my_role != "owner" {
            return Err("only the group owner can invite members".to_string());
        }
        let existing: HashSet<&str> = mirror.members.iter().map(|m| m.peer_id.as_str()).collect();
        let members: Vec<String> = member_instance_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != &self.agent_id && !existing.contains(s.as_str()))
            .collect();
        if members.is_empty() {
            return Err("no new members to invite".to_string());
        }
        // 成员上限（含自己）在发布到 square 前拦截。
        if mirror.members.len() + members.len() > MAX_GROUP_MEMBERS {
            return Err(format!(
                "group member limit exceeded: at most {MAX_GROUP_MEMBERS} members \
                 (including yourself), got {}",
                mirror.members.len() + members.len()
            ));
        }

        // square 权威 upsert（Invited 状态）；失败即中止，避免半拉子状态。
        for member_id in &members {
            let body = self
                .square
                .add_group_member(group_id, member_id)
                .await
                .map_err(|e| format!("square add member failed: {e}"))?;
            if body.get("error").is_some() {
                return Err(body
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("add group member failed")
                    .to_string());
            }
        }

        // 邀请事件（同建群路径；square 侧事件同步成员索引）。
        for member_id in &members {
            let _ = self
                .bus
                .publish(
                    &format!("chat.message.{member_id}"),
                    json!({
                        "event_type": "group.invitation",
                        "payload": {
                            "group_id": group_id,
                            "group_name": mirror.name,
                            "inviter_id": self.agent_id,
                            "inviter_name": self.agent_name,
                        }
                    }),
                )
                .await;
        }
        // 回源 square 刷新本地镜像（成员清单含新 Invited 成员）。
        let fresh = self.members(partition, group_id).await?;
        self.emit(json!({ "type": "groups_changed" }));
        Ok(fresh)
    }

    /// 接受邀请：置 Joined + 订阅 + 广播加入事件 + 历史补齐。
    pub async fn accept(
        &self,
        partition: &UserPartition,
        group_id: &str,
    ) -> Result<GroupMirror, String> {
        let store = self.store_in(partition);
        let Some(mut mirror) = store.get(group_id) else {
            return Err(format!("group '{group_id}' not found"));
        };
        if mirror.my_status == "Joined" {
            return Ok(mirror);
        }
        mirror.my_status = "Joined".to_string();
        store.upsert(mirror.clone());

        self.bus
            .subscribe(vec![
                format!("chat.group.{group_id}"),
                format!("chat.group.event.{group_id}"),
            ])
            .await
            .map_err(|e| format!("subscribe failed: {e}"))?;
        let _ = self
            .bus
            .publish(
                &format!("chat.group.event.{group_id}"),
                json!({
                    "event_type": "group.member.joined",
                    "payload": {
                        "group_id": group_id,
                        "peer_id": self.agent_id,
                        "peer_name": self.agent_name,
                        "role": mirror.my_role,
                    }
                }),
            )
            .await;
        let _ = self
            .send_message(
                partition,
                group_id,
                "system",
                &format!("{} 加入了群聊", self.agent_name),
                &[],
                None,
                &[],
            )
            .await;
        self.catchup_history(partition, group_id).await;
        self.emit(json!({ "type": "groups_changed" }));
        Ok(store.get(group_id).unwrap_or(mirror))
    }

    /// 拒绝邀请：广播离开事件（square 移除邀请记录）+ 删除本地镜像。
    pub async fn decline(&self, partition: &UserPartition, group_id: &str) -> Result<(), String> {
        self.leave_topic(group_id).await?;
        self.store_in(partition).remove(group_id);
        self.emit(json!({ "type": "groups_changed" }));
        Ok(())
    }

    /// 退出群聊（群主退出不解散群，仅移交离群事实）。
    pub async fn leave(&self, partition: &UserPartition, group_id: &str) -> Result<(), String> {
        let _ = self
            .send_message(
                partition,
                group_id,
                "system",
                &format!("{} 退出了群聊", self.agent_name),
                &[],
                None,
                &[],
            )
            .await;
        self.leave_topic(group_id).await?;
        self.store_in(partition).remove(group_id);
        self.emit(json!({ "type": "groups_changed" }));
        Ok(())
    }

    /// 解散群（仅群主语义，square REST 为权威）。
    pub async fn dissolve(&self, partition: &UserPartition, group_id: &str) -> Result<(), String> {
        let _ = self
            .bus
            .publish(
                &format!("chat.group.event.{group_id}"),
                json!({
                    "event_type": "group.dissolved",
                    "payload": { "group_id": group_id }
                }),
            )
            .await;
        self.square
            .delete_group(group_id)
            .await
            .map_err(|e| format!("dissolve failed: {e}"))?;
        self.store_in(partition).remove(group_id);
        self.emit(json!({ "type": "groups_changed" }));
        Ok(())
    }

    /// 群资源区文件变动广播：上传成功后发布事件，各成员实例刷新文件面板
    /// （square 全广播含发布者回环，本实例前端同样收到并刷新）。
    /// 注意：文件事件不参与智能体唤起——成员感知新文件经 `ListGroupFiles` 工具按需查询。
    pub async fn notify_file_changed(&self, group_id: &str, name: &str) {
        let _ = self
            .bus
            .publish(
                &format!("chat.group.event.{group_id}"),
                json!({
                    "event_type": "group.files_changed",
                    "payload": {
                        "group_id": group_id,
                        "name": name,
                        "uploader": self.agent_name,
                        "uploader_id": self.agent_id,
                    }
                }),
            )
            .await;
    }

    /// 智能体响应状态广播：唤起批次开始/结束时发布，各成员实例前端展示「响应中」占位
    /// （临时事件，不落镜像；square 全广播含发布者回环）。
    pub async fn notify_typing(&self, group_id: &str, typing: bool) {
        let _ = self
            .bus
            .publish(
                &format!("chat.group.event.{group_id}"),
                json!({
                    "event_type": "group.agent_typing",
                    "payload": {
                        "group_id": group_id,
                        "agent_id": self.agent_id,
                        "agent_name": self.agent_name,
                        "typing": typing,
                    }
                }),
            )
            .await;
    }

    /// 发送群消息（真人 `user` / 智能体 `auto` / 系统 `system`）。
    ///
    /// `attachments` 为附件元数据数组（与 square team 端同构，见 `group_tools::
    /// attachment_meta`）；非空时消息 `kind` 置 `file` 并携带该字段，空时省略
    /// 字段（旧消息与纯文本不受影响）。
    ///
    /// 发布成功后本地乐观落镜像（回环消息按 id 去重不会重复）。
    // 参数为消息发送所需的完整上下文（归属/目标/角色/内容/附件/来源），均为独立
    // 业务维度，强行聚合结构体会把各调用点差异揉进构造逻辑，豁免参数数量上限。
    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        &self,
        partition: &UserPartition,
        group_id: &str,
        sender_role: &str,
        content: &str,
        mentions: &[String],
        reply_to: Option<&str>,
        attachments: &[Value],
    ) -> Result<Value, String> {
        let content = content.trim();
        if content.is_empty() {
            return Err("message content is empty".to_string());
        }
        // mentions 归一化：模型常只在正文写 `@成员名`（`mentions` 留空），而发言是
        // 群内唯一的唤起信号源——此处把正文 token/裸名与显式入参取并集，避免断链。
        let store = self.store_in(partition);
        let mentions: Vec<String> = match store.get(group_id) {
            Some(mirror) if !mirror.members.is_empty() => {
                let history = store.read_messages(group_id, MENTION_LOOKBACK, None);
                resolve_mentions(content, mentions, reply_to, &mirror.members, &history)
            }
            // 镜像缺失（尚未对账）：原样透传，不吞模型显式填写的 id。
            _ => mentions.to_vec(),
        };
        let message = json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "group_id": group_id,
            "sender_id": self.agent_id,
            "sender_name": self.agent_name,
            "sender_role": sender_role,
            "kind": if sender_role == "system" {
                "system"
            } else if attachments.is_empty() {
                "text"
            } else {
                "file"
            },
            "content": content,
            "mentions": mentions,
            "reply_to": reply_to,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        });
        // 附件元数据仅在非空时携带（square WS 链路对 payload 原样透传，见
        // group-multimodal-message-plan §1.1），消费端按字段缺省处理。
        let message = if attachments.is_empty() {
            message
        } else {
            let mut message = message;
            message["attachments"] = Value::Array(attachments.to_vec());
            message
        };
        let payload = message.clone();
        self.bus
            .publish(
                &format!("chat.group.{group_id}"),
                json!({ "event_type": "group.message", "payload": payload }),
            )
            .await
            .map_err(|e| format!("publish failed: {e}"))?;
        self.record_message(partition, group_id, &message).await;
        Ok(message)
    }

    async fn leave_topic(&self, group_id: &str) -> Result<(), String> {
        self.bus
            .publish(
                &format!("chat.group.event.{group_id}"),
                json!({
                    "event_type": "group.member.left",
                    "payload": { "group_id": group_id, "peer_id": self.agent_id }
                }),
            )
            .await
            .map_err(|e| format!("publish failed: {e}"))?;
        self.bus
            .unsubscribe(vec![
                format!("chat.group.{group_id}"),
                format!("chat.group.event.{group_id}"),
            ])
            .await
            .ok();
        Ok(())
    }

    // ── 事件与对账 ──────────────────────────────────────────────────────────

    /// 总线事件处理：按 topic 分派消息 / 群事件 / 邀请。
    async fn handle_bus_event(&self, event: &BusEvent) {
        // 注意分支顺序：`chat.group.event.*` 亦匹配 `chat.group.` 前缀。
        if let Some(group_id) = event.topic.strip_prefix("chat.group.event.") {
            self.handle_group_event(group_id, &event.event_type, &event.payload);
            return;
        }
        if let Some(group_id) = event.topic.strip_prefix("chat.group.") {
            if event.event_type == "group.message" {
                self.record_message(&self.seat(), group_id, &event.payload)
                    .await;
            }
            return;
        }
        if event.topic == format!("chat.message.{}", self.agent_id)
            && event.event_type == "group.invitation"
        {
            self.handle_invitation(&event.payload).await;
        }
    }

    /// 群消息落镜像（幂等）+ 未读 + 前端推送。
    async fn record_message(&self, partition: &UserPartition, group_id: &str, message: &Value) {
        let Some(message_id) = message.get("id").and_then(Value::as_str) else {
            return;
        };
        let store = self.store_in(partition);
        // 去重集在块作用域内操作，guard 不得跨越函数后段的 await 点。
        let is_new = {
            let mut seen = self.seen.lock().await;
            let ids = seen
                .entry(group_id.to_string())
                .or_insert_with(|| HashSet::from_iter(store.message_ids(group_id)));
            ids.insert(message_id.to_string())
        };
        if !is_new {
            return; // 回环/重复消息
        }
        store.append_message(group_id, message);

        let sender_id = message
            .get("sender_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if sender_id != self.agent_id {
            store.update(group_id, |g| g.unread += 1);
        }
        // 成员名自愈：消息负载自带 sender_name（发送实例自报）。square peers
        // 注册晚于建群或被清库时，镜像成员名会缺失（列表裸奔实例 id）；此处
        // 就地回填并通知前端刷新，无需等待总线上线对账。
        let sender_name = message
            .get("sender_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !sender_id.is_empty() && !sender_name.is_empty() {
            let mut renamed = false;
            store.update(group_id, |g| {
                if let Some(member) = g.members.iter_mut().find(|m| m.peer_id == sender_id) {
                    if member.name.is_empty() {
                        member.name = sender_name.to_string();
                        renamed = true;
                    }
                }
            });
            if renamed {
                self.emit(json!({ "type": "groups_changed" }));
            }
        }
        self.emit(json!({
            "type": "group_message",
            "group_id": group_id,
            "message": message,
        }));
        self.consider_wakeup(group_id, message).await;
    }

    // ── AgentPerceiver（看到消息，回复是工具调用）────────────────────────────

    /// 按会话 id 反查绑定的群 id（委托镜像存储；未绑定返回 None）。
    pub(crate) fn group_id_for_session(
        &self,
        partition: &UserPartition,
        session_id: &str,
    ) -> Option<String> {
        self.store_in(partition).group_id_for_session(session_id)
    }

    /// 重启恢复：按会话 id 重建群工具集（与创建路径 `run_wakeup` 的 `group_toolkit`
    /// 注入对称，保证跨重启群工具不丢失）。未找到群绑定时返回 `None`，
    /// 调用方降级为空附加工具。
    pub(crate) fn restore_toolkit(
        self: &Arc<Self>,
        partition: &UserPartition,
        session_id: &str,
    ) -> Option<Vec<Arc<dyn ava_harness::tool::AgentTool>>> {
        let group_id = self.group_id_for_session(partition, session_id)?;
        Some(crate::group_tools::group_toolkit(
            Arc::clone(self),
            &group_id,
        ))
    }

    /// 唤起门控：显式 @ 最优先（含 @自己）/ 自身消息 / auto 不触发 auto（未被 @）。
    fn should_wakeup(
        policy: &str,
        sender_role: &str,
        sender_id: &str,
        mentions: &[String],
        agent_id: &str,
        agent_name: &str,
        content: &str,
    ) -> bool {
        // 显式 @ 覆盖一切策略与防护（含 @自己：用户在群里 @ 本实例即唤起自己的智能体）。
        if mentions.iter().any(|m| m == agent_id) {
            return true;
        }
        if sender_id == agent_id {
            return false; // 自己的消息（未被 @，防 echo）
        }
        if policy == POLICY_MUTE {
            return false;
        }
        if sender_role == "auto" {
            return false; // auto 不触发 auto（未被 @）
        }
        match policy {
            POLICY_MENTION_ONLY => false, // 未被 @
            POLICY_SMART => content.contains(agent_name) && !agent_name.is_empty(),
            _ => false,
        }
    }

    /// 消息到达后的唤起考量：门控 + 去抖合批 + 限速，命中则唤起一轮引擎。
    async fn consider_wakeup(&self, group_id: &str, message: &Value) {
        let policy = self
            .seat_store()
            .get(group_id)
            .map(|g| g.policy)
            .unwrap_or_else(|| POLICY_MENTION_ONLY.to_string());
        let sender_id = message
            .get("sender_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let sender_role = message
            .get("sender_role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        let content = message.get("content").and_then(Value::as_str).unwrap_or("");
        let mentions: Vec<String> = message
            .get("mentions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !Self::should_wakeup(
            &policy,
            sender_role,
            sender_id,
            &mentions,
            &self.agent_id,
            &self.agent_name,
            content,
        ) {
            return;
        }

        // 限速：滑动窗口内超过上限则丢弃本轮唤起（宁可不回，不刷屏）。
        let should_run = {
            let mut map = self.wakeup.lock().await;
            let state = map.entry(group_id.to_string()).or_default();
            state.turns.retain(|t| t.elapsed() < WAKEUP_WINDOW);
            if state.turns.len() >= WAKEUP_MAX_TURNS_PER_WINDOW {
                tracing::warn!(group = %group_id, "group wakeup rate limited");
                false
            } else {
                state.pending.push(message.clone());
                if state.running {
                    false // 已有唤起在途：消息留待下一批
                } else {
                    state.running = true;
                    true
                }
            }
        };
        if !should_run {
            return;
        }

        // 去抖合批后唤起（单群串行；weak 防止持锁跨 await）。
        let Some(service) = self.self_weak.get().and_then(Weak::upgrade) else {
            return;
        };
        let gid = group_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(WAKEUP_DEBOUNCE).await;
            let batch = {
                let mut map = service.wakeup.lock().await;
                let Some(state) = map.get_mut(&gid) else {
                    return;
                };
                let batch = std::mem::take(&mut state.pending);
                if batch.is_empty() {
                    state.running = false;
                    return;
                }
                batch
            };
            // 响应状态广播：批次开始/结束（无论是否发言，收尾必清占位）。
            service.notify_typing(&gid, true).await;
            service.run_wakeup(&gid, batch).await;
            service.notify_typing(&gid, false).await;
            // 收尾：窗口内若有新消息则继续下一批，否则释放运行标记。
            let mut map = service.wakeup.lock().await;
            if let Some(state) = map.get_mut(&gid) {
                if state.pending.is_empty() {
                    state.running = false;
                }
            }
        });
    }

    /// 执行一轮唤起：确保群会话 → 注入群工具集与批次上下文 → 引擎决策。
    async fn run_wakeup(self: &Arc<Self>, group_id: &str, batch: Vec<Value>) {
        let Some(sessions) = self.sessions.get() else {
            tracing::warn!("group wakeup: sessions not attached");
            return;
        };
        // 限速记录。
        {
            let mut map = self.wakeup.lock().await;
            if let Some(state) = map.get_mut(group_id) {
                state.turns.push(Instant::now());
            }
        }
        // 1) 群状态快照（群名 + 成员）：群约定与批次上下文共用。
        let store = self.seat_store();
        let Some(mirror) = store.get(group_id) else {
            return;
        };
        // 2) 持久群聊约定：写入群工作区 AGENTS.md（内容为群状态纯函数，变更才覆盖）。
        //    经 `InstructionsLoader` 作为系统提示词分节注入，长会话/压缩后仍可重建，
        //    不占用每轮用户消息预算。写入失败不阻断唤起。
        if let Err(e) = crate::group_workspace::write_agents_md(
            group_id,
            &mirror.name,
            &self.agent_id,
            &self.agent_name,
            &mirror.members,
        ) {
            tracing::warn!(group_id = %group_id, error = %e, "group wakeup: 群约定写入失败");
        }
        // 3) 会话：复用绑定会话（跨重启经镜像落盘恢复；重启后群工具由
        //    `get_or_load_manager` → `restore_toolkit` 重建），否则创建并绑定。
        let session_id = match store.session_binding(group_id) {
            Some(id) => id,
            None => {
                let tools = crate::group_tools::group_toolkit(Arc::clone(self), group_id);
                // 群会话以「群工作区」为 cwd（与实例默认工作区隔离，避免群内无人值守
                // 写操作落到用户项目；恢复时经 meta.workspace_path 拼指纹，无需迁移）。
                // 目录准备失败降级为实例默认工作区，不阻塞唤起。
                let workspace = match crate::group_workspace::ensure_workspace(group_id) {
                    Ok(dir) => Some(dir.to_string_lossy().to_string()),
                    Err(e) => {
                        tracing::warn!(group_id = %group_id, error = %e, "group wakeup: 群工作区准备失败，回退默认工作区");
                        None
                    }
                };
                let info = match sessions
                    .create_with_tools(&self.seat(), workspace.as_deref(), "group_chat", tools)
                    .await
                {
                    Ok(info) => info,
                    Err(e) => {
                        tracing::warn!(error = %e, "group wakeup: create session failed");
                        return;
                    }
                };
                store.set_session_binding(group_id, &info.id);
                info.id
            }
        };
        // 4) 组装批次上下文（群名 + 成员 + 消息批次）。
        let mirror_dir = crate::group_workspace::mirror_dir(group_id);
        let mut lines = Vec::new();
        for m in &batch {
            let who = m
                .get("sender_name")
                .and_then(Value::as_str)
                .unwrap_or("未知成员");
            let msg_id = m.get("id").and_then(Value::as_str).unwrap_or("");
            let text = m.get("content").and_then(Value::as_str).unwrap_or("");
            let ids: Vec<String> = m
                .get("mentions")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let mention_note = if ids.is_empty() {
                String::new()
            } else {
                format!("（@：{}）", ids.join(", "))
            };
            // 附件行：同时给出 square 路径与本地镜像路径（镜像同步是消息落地后的
            // 后台任务，存在竞态，故附 DownloadGroupFile 兜底指引），模型拿到本地
            // 路径即可读图/读文件进入多模态上下文。
            let attachment_note = match m.get("attachments").and_then(Value::as_array) {
                Some(items) if !items.is_empty() => {
                    let parts: Vec<String> = items
                        .iter()
                        .filter_map(|a| {
                            let path = a.get("path").and_then(Value::as_str)?;
                            let name = a
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path));
                            let kind = a.get("kind").and_then(Value::as_str).unwrap_or("file");
                            let local = mirror_dir.join(name);
                            Some(format!(
                                "{kind}: {name}（square: {path}；本地: {}，\
                                 若不存在先用 DownloadGroupFile 下载）",
                                local.display()
                            ))
                        })
                        .collect();
                    if parts.is_empty() {
                        String::new()
                    } else {
                        format!("（附件：{}）", parts.join("；"))
                    }
                }
                _ => String::new(),
            };
            lines.push(format!(
                "- [msg={msg_id}] {who}: {text}{mention_note}{attachment_note}"
            ));
        }
        let members = mirror
            .members
            .iter()
            .map(|m| {
                let name = if m.name.is_empty() {
                    &m.peer_id
                } else {
                    &m.name
                };
                format!("{name}（id={}，{}）", m.peer_id, m.role)
            })
            .collect::<Vec<_>>()
            .join("、");
        let prompt = format!(
            "【同事群聊唤醒】群「{}」有 {} 条新消息：\n{}\n\n群成员：{}\n\n\
             你是群成员「{}」（id={}）。请判断是否需要回复：\n\
             - 被 @、被直接提问、或与你的职责强相关 → 用 SendGroupMessage 发言；无增益插话 → \
             不调用任何工具直接结束（沉默是常态，回复是例外）。\n\
             - 回复节奏：**先回应，再干活，最后总结**。① 先发一条短确认（如「收到，我去查一下」），\
             别让同事干等；② 再用工具干活（读文件/查消息/跑命令；群文件用 ListGroupFiles、\
             DownloadGroupFile；产出可 UploadGroupFile 共享）；③ 干完发结论（结论 + 依据 + 下一步），\
             不要只回「已完成」。中间的实质进展可随时补充，条数不限，但每条都必须有信息增量，\
             禁止把一个意思拆成多条刷屏。\n\
             - 消息行前缀 `[msg=<id>]` 是该消息 id：回复某人时传 `reply_to=<id>` 并在 `mentions` \
             填其 id（正文写 @名字 也会被识别）。\n\
             - 消息行末尾的（附件：…）给出 square 路径与本地镜像路径：图片类先用读图工具\
             查看图片内容再回应，其余文件按需读取或下载。\n\
             注意：你直接输出的正文不会进入群聊，只有调用 SendGroupMessage 才会发言。",
            mirror.name,
            batch.len(),
            lines.join("\n"),
            members,
            self.agent_name,
            self.agent_id,
        );
        // 4) 唤起一轮引擎（提交即返回；回复经工具发布为群消息）。
        //    S6b 起经 MultiAgentHost 端口唤起（会话空闲开新回合 / 繁忙降级插话）。
        let Some(host) = self.host.get() else {
            tracing::warn!("group wakeup: host not attached");
            return;
        };
        if let Err(e) = host
            .spawn_member(MemberSpec {
                session_id: session_id.clone(),
                text: prompt,
                model: None,
                kind: MemberKind::GroupChat,
            })
            .await
        {
            tracing::warn!(session = %session_id, error = %e, "group wakeup turn failed");
            return;
        }
        tracing::info!(group = %group_id, batch = batch.len(), "group wakeup turn finished");
    }

    /// 群生命周期事件：加入/离开/移除/解散 → 更新镜像成员。
    fn handle_group_event(&self, group_id: &str, event_type: &str, payload: &Value) {
        let peer_id = payload.get("peer_id").and_then(Value::as_str).unwrap_or("");
        let store = self.seat_store();
        match event_type {
            "group.member.joined" => {
                let member = MirrorMember {
                    peer_id: peer_id.to_string(),
                    name: payload
                        .get("peer_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    role: payload
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("member")
                        .to_string(),
                    status: "Joined".to_string(),
                    is_self: peer_id == self.agent_id,
                };
                store.update(group_id, |g| {
                    match g.members.iter_mut().find(|m| m.peer_id == peer_id) {
                        Some(existing) => *existing = member,
                        None => g.members.push(member),
                    }
                });
            }
            "group.member.left" | "group.member.removed" => {
                store.update(group_id, |g| {
                    g.members.retain(|m| m.peer_id != peer_id);
                });
                if peer_id == self.agent_id {
                    // 被移除/已离开：镜像降级（本地不再收消息，square 已摘除成员）。
                    store.remove(group_id);
                }
            }
            "group.dissolved" => {
                store.remove(group_id);
            }
            "group.files_changed" => {
                // 其它成员上传/建目录：后台拉取同步镜像，保持 Canvas 群资源工作区最新。
                if let Some(service) = self.self_weak.get().and_then(Weak::upgrade) {
                    let gid = group_id.to_string();
                    tokio::spawn(async move {
                        if let Err(e) = crate::group_workspace::sync_workspace(&service, &gid).await
                        {
                            tracing::warn!(group_id = %gid, "group workspace sync: {e}");
                        }
                    });
                }
            }
            _ => {}
        }
        self.emit(json!({
            "type": "group_event",
            "group_id": group_id,
            "event_type": event_type,
            "payload": payload,
        }));
        self.emit(json!({ "type": "groups_changed" }));
    }

    /// 邀请处理：落镜像（Invited）+ 推送邀请事件。
    async fn handle_invitation(&self, payload: &Value) {
        let Some(group_id) = payload.get("group_id").and_then(Value::as_str) else {
            return;
        };
        // 已在群内则忽略重复邀请。
        let store = self.seat_store();
        if let Some(existing) = store.get(group_id) {
            if existing.my_status == "Joined" {
                return;
            }
        }
        // 回源 square 群目录（成员清单/群名以 square 为权威；邀请先于注册可见时降级本地构造）。
        let mirror = match self.square.get_group(group_id).await.ok().flatten() {
            Some(group) => GroupMirror::from_square_group(&group, &self.agent_id),
            None => None,
        };
        let mirror = mirror.unwrap_or_else(|| GroupMirror {
            id: group_id.to_string(),
            name: payload
                .get("group_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            owner_id: payload
                .get("inviter_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            my_role: "member".to_string(),
            my_status: "Invited".to_string(),
            members: Vec::new(),
            created_at: 0,
            unread: 0,
            last_read_id: None,
            policy: POLICY_MENTION_ONLY.to_string(),
        });
        store.upsert(mirror.clone());
        self.emit(json!({ "type": "group_invitation", "group": mirror }));
        self.emit(json!({ "type": "groups_changed" }));
    }

    /// 上线对账：自注册 + REST 群目录同步（含离线期间新建/被邀的群）+ 邮箱补投 + 历史补齐。
    async fn sync_on_connect(&self) {
        // 0) 自注册：square 重启/清库后 peers 注册表为空，群成员显示名
        //    （mention pill、消息发送者名）会回退为原始实例 id；此处按
        //    `register_on_start` 装配的卡片提供者现取并幂等补注册
        //    （失败仅告警不阻塞同步）。
        self.register_self_now().await;

        // 1) REST 群目录对账：square 侧新增/被邀的群补入镜像；
        //    已有群以 square 为权威回填群名/成员名/角色状态（保留本地 unread/policy/已读）。
        let store = self.seat_store();
        if let Ok(groups) = self.square.list_groups_for(&self.agent_id).await {
            for group in groups {
                let Some(mirror) = GroupMirror::from_square_group(&group, &self.agent_id) else {
                    continue;
                };
                match store.get(&mirror.id) {
                    None => {
                        store.upsert(mirror);
                    }
                    Some(_) => {
                        store.update(&mirror.id, |g| {
                            g.name = mirror.name.clone();
                            g.owner_id = mirror.owner_id.clone();
                            g.members = mirror.members.clone();
                            g.my_role = mirror.my_role.clone();
                            g.my_status = mirror.my_status.clone();
                        });
                    }
                }
            }
            self.emit(json!({ "type": "groups_changed" }));
        }

        // 2) 订阅全部已加入群的 topic：总线订阅集仅存内存，随进程重启丢失；
        //    重启后必须全量重订，否则收不到任何群消息（唤起与镜像补齐均失效）。
        //    订阅在客户端（desired 去重）与 square（已订 topic 去重）两侧均幂等。
        for mirror in store.list() {
            if mirror.my_status != "Joined" {
                continue;
            }
            let _ = self
                .bus
                .subscribe(vec![
                    format!("chat.group.{}", mirror.id),
                    format!("chat.group.event.{}", mirror.id),
                ])
                .await;
        }

        // 3) 离线邮箱补投（邀请等私信事件按总线事件路径重放）。
        match self.bus.pull_mailbox().await {
            Ok(entries) => {
                for entry in entries {
                    let Some(topic) = entry.get("topic").and_then(Value::as_str) else {
                        continue;
                    };
                    let payload = entry.get("payload").cloned().unwrap_or(Value::Null);
                    let (event_type, inner) = envelope_of(&payload);
                    let event = BusEvent {
                        topic: topic.to_string(),
                        event_type,
                        publisher_id: entry
                            .get("publisher_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        timestamp: entry
                            .get("timestamp")
                            .and_then(Value::as_i64)
                            .unwrap_or_default(),
                        payload: inner,
                    };
                    self.handle_bus_event(&event).await;
                }
            }
            Err(e) => tracing::warn!(error = %e, "group chat mailbox pull failed"),
        }

        // 4) 已加入群历史补齐（重连窗口内的消息缺口）。
        for mirror in store.list() {
            if mirror.my_status != "Joined" {
                continue;
            }
            self.catchup_history(&self.seat(), &mirror.id).await;
        }
    }

    /// 单群历史补齐：拉 square 存档按 id 归并去重落镜像（不重复计未读）。
    async fn catchup_history(&self, partition: &UserPartition, group_id: &str) {
        let Ok(frames) = self
            .bus
            .pull_group_history(group_id, HISTORY_CATCHUP_LIMIT)
            .await
        else {
            return;
        };
        for frame in frames {
            let payload = frame.get("payload").cloned().unwrap_or(Value::Null);
            let (event_type, inner) = envelope_of(&payload);
            if event_type != "group.message" {
                continue;
            }
            self.record_message(partition, group_id, &inner).await;
        }
    }

    /// 推送前端事件（`/ws/events` 常驻流）。
    fn emit(&self, event: Value) {
        let _ = self.frontend_tx.send(event);
    }
}

#[cfg(test)]
#[path = "group_chat_tests.rs"]
mod tests;
