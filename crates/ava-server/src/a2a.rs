//! A2A 桥接模块：将 A2A 任务桥接到 Ava 主智能体执行。
//!
//! 分层对齐 a2a 官方教程（a2a-python `RequestHandler` / `AgentExecutor`）设计：
//! - [`ServerA2aHandler`](协议编排)：实现 `a2a_rs` 的 [`AsyncMessageHandler`] 端口，
//!   `process_message` **立即返回** Working 状态（「立即应答、稍后完成」语义按
//!   a2a-rs 官方指引直接实现 `AsyncMessageHandler`——同步形态的 `Responder`
//!   承载不了增量广播），把业务决策委托给 [`AvaAgentExecutor`]；任务存储与流式
//!   订阅由装配侧的 `JsonRpcAdapter` + `InMemoryTaskStorage`（TaskStore）+
//!   `InMemoryStreamingHandler`（EventQueue）托管。
//! - [`AvaAgentExecutor`](业务执行，命名对齐官方 AgentExecutor)：入口 `execute`
//!   驱动主智能体完整执行循环（工具调用、权限审批、多轮推理），并把引擎增量事件
//!   （`AssistantDelta`）实时转发给 A2A 订阅者（SSE），从而支持 **流式传输**——
//!   A2A 成为类似钉钉/飞书/微信的消息渠道，只是协议为 AI-to-AI。
//!
//! 同时提供标准 AgentCard 生成器。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ava_a2a::{
    A2AError, AgentCapabilities, AgentCard, AgentExtension, AgentInfoProvider, AgentSkill,
    Artifact, AsyncMessageHandler, AsyncTaskLifecycle, InMemoryTaskStorage, Message, Part,
    RequestContext, Role, SecurityScheme, Task, TaskArtifactUpdateEvent, TaskState, TaskStatus,
    TaskStatusUpdateEvent,
};
use ava_harness::skills::SkillLoader;
use ava_harness::tools::{ApprovalOutcome, PermissionRequest};
use ava_harness::transcript::UserPartition;
use buffa_types::google::protobuf::Struct;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::seat::SeatSlot;
use crate::session_run::{PresentedFileRef, SessionEvent};
use crate::sessions::SessionService;

/// A2A 协议编排处理器（官方 `RequestHandler` 语境）：桥接 `AsyncMessageHandler`
/// 端口，托管任务生命周期置位并把业务执行委托给 [`AvaAgentExecutor`]。
#[derive(Clone)]
pub struct ServerA2aHandler {
    /// 业务执行器（官方 AgentExecutor 语境）：驱动主 agent 完整执行循环并产事件。
    executor: AvaAgentExecutor,
    /// 任务存储（官方 TaskStore 语境）：编排侧把任务置为 Working。
    storage: InMemoryTaskStorage,
    /// 本实例对外 JSON-RPC 端点（形如 `http://host:port/a2a`），写入 AgentCard。
    endpoint: String,
    /// 实例唯一 ID（持久化，跨重启稳定），写入 AgentCard extensions 并作注册标识。
    instance_id: String,
    /// 实例显示名称（用户可配置），写入 AgentCard。
    instance_name: String,
    /// 实例描述（用户可配置），写入 AgentCard。
    instance_description: String,
    /// 实例归属（用户基本信息，用户可配置），写入 AgentCard extensions 表明来源。
    owner: String,
    /// 技能声明列表（用户可配置），写入 AgentCard `skills`，向外部实例宣告能力。
    skills: Vec<crate::app_settings::InstanceSkill>,
    /// 是否已在 `/a2a` 与 well-known 端点挂载 Bearer Authenticator（阶段 2）。
    /// 为 true 时卡片填充官方 `securitySchemes`/`securityRequirements`（bearer）。
    auth_required: bool,
    /// 卡片签发器（阶段 6 P1 卡签名）：私钥自 `data_dir/a2a_signing_key` 加载
    /// 或生成；`None` = 密钥设施不可用（fail-open，卡片不签名）。
    signer: Option<ava_a2a::signing::CardSigner>,
    /// 当前登录用户身份的外部订阅端（`AuthService` 身份广播）。
    /// 卡片每次生成时现取，登录/登出/资料变更后无需重启进程即可刷新。
    identity: Option<tokio::sync::watch::Receiver<Option<crate::auth::UserPublic>>>,
}

impl ServerA2aHandler {
    /// 构造参数均为具名装配项（实例元信息 + 端口句柄），打包成结构体反而增加一层间接。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sessions: Arc<SessionService>,
        streaming: Arc<dyn ava_a2a::AsyncStreamingHandler>,
        storage: InMemoryTaskStorage,
        endpoint: String,
        instance_id: String,
        instance_name: String,
        instance_description: String,
        owner: String,
        skills: Vec<crate::app_settings::InstanceSkill>,
        active_workspace: Arc<RwLock<Option<String>>>,
        data_dir: PathBuf,
        seat: Arc<SeatSlot>,
    ) -> Self {
        // 卡签名（阶段 6 P1）：kid = 实例 id 前 8 字符；密钥不可用时 fail-open
        // （与鉴权 fail-open 同风格，卡片不带 signatures）。
        let signer = ava_a2a::signing::CardSigner::load_or_generate(
            &data_dir.join(ava_a2a::signing::SIGNING_KEY_FILE),
            instance_id.chars().take(8).collect::<String>(),
        )
        .ok();
        ServerA2aHandler {
            executor: AvaAgentExecutor::new(
                sessions,
                streaming,
                storage.clone(),
                active_workspace,
                data_dir,
                seat,
            ),
            storage,
            endpoint,
            instance_id,
            instance_name,
            instance_description,
            owner,
            skills,
            auth_required: false,
            identity: None,
            signer,
        }
    }

    /// 注入认证开关：`/a2a` 与 well-known 端点已挂 Bearer Authenticator 时为
    /// true，卡片据此填充官方 `securitySchemes`/`securityRequirements`。
    #[must_use]
    pub fn with_auth_required(mut self, /*required*/ required: bool) -> Self {
        self.auth_required = required;
        self
    }

    /// 注入裁决回填端口（阶段 4 input-required 闭环）：审批/提问挂起为
    /// `InputRequired` 并支持同 context 续发恢复；未注入时维持现行为。
    #[must_use]
    pub fn with_decision_sink(mut self, sink: Arc<dyn A2aDecisionSink>) -> Self {
        self.executor.backfill = Some(sink);
        self
    }

    /// 注入登录身份订阅端：AgentCard 据此展示当前登录用户（`ava.user.*`）。
    #[must_use]
    pub fn with_identity(
        mut self,
        identity: tokio::sync::watch::Receiver<Option<crate::auth::UserPublic>>,
    ) -> Self {
        self.identity = Some(identity);
        self
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// 卡片签名密钥（阶段 6 P2 补充）：webhook JWT 签发与 JWKS 端点复用同一
    /// Ed25519 密钥对；None = 密钥设施不可用（fail-open）。
    pub fn signer(&self) -> Option<&ava_a2a::signing::CardSigner> {
        self.signer.as_ref()
    }

    /// JWKS 响应体（`/.well-known/jwks.json`）：无签名密钥时返回 None（端点 404）。
    pub fn jwks(&self) -> Option<serde_json::Value> {
        self.signer.as_ref().map(ava_a2a::signing::CardSigner::jwks)
    }

    /// 当前登录用户（无身份订阅端或未登录时返回 None）。
    fn current_identity(&self) -> Option<crate::auth::UserPublic> {
        self.identity.as_ref().and_then(|rx| rx.borrow().clone())
    }

    /// 生成本实例的标准 AgentCard（A2A v1.0，JSON-RPC 主接口 + 流式能力）。
    pub fn agent_card(&self) -> AgentCard {
        let mut capabilities = AgentCapabilities {
            streaming: Some(true),
            ..Default::default()
        };
        let identity = self.current_identity();
        // 实例唯一标识，供注册中心/对端区分实例。
        capabilities.extensions = vec![
            AgentExtension {
                uri: "ava.instance.id".to_string(),
                description: self.instance_id.clone(),
                required: false,
                ..Default::default()
            },
            // 来源标识：优先当前登录用户昵称，未登录时回退用户手填值（兼容旧逻辑）。
            AgentExtension {
                uri: "ava.instance.owner".to_string(),
                description: identity
                    .as_ref()
                    .map_or_else(|| self.owner.clone(), |u| u.nickname.clone()),
                required: false,
                ..Default::default()
            },
        ];
        // 登录用户身份：每次生成时现取，支持同一实例切换用户而 peer id 不变。
        // 未登录时这四个 extension 全部缺省（不写空串占位）。
        if let Some(user) = identity {
            capabilities.extensions.push(AgentExtension {
                uri: "ava.user.id".to_string(),
                description: user.id,
                required: false,
                ..Default::default()
            });
            capabilities.extensions.push(AgentExtension {
                uri: "ava.user.username".to_string(),
                description: user.username,
                required: false,
                ..Default::default()
            });
            capabilities.extensions.push(AgentExtension {
                uri: "ava.user.nickname".to_string(),
                description: user.nickname,
                required: false,
                ..Default::default()
            });
            if let Some(avatar) = user.avatar {
                capabilities.extensions.push(AgentExtension {
                    uri: "ava.user.avatar".to_string(),
                    description: avatar,
                    required: false,
                    ..Default::default()
                });
            }
        }
        let card = build_agent_card(&AgentCardParams {
            name: self.instance_name.clone(),
            description: self.instance_description.clone(),
            endpoint: self.endpoint.clone(),
            capabilities,
            skills: self
                .skills
                .iter()
                .map(|s| {
                    AgentSkill::new(
                        s.id.clone(),
                        s.name.clone(),
                        s.description.clone(),
                        s.tags.clone(),
                    )
                })
                .collect(),
            auth_required: self.auth_required,
        });
        // 阶段 6 P1 卡签名：RFC 8785 规范化 + Ed25519 JWS（header 内嵌 jwk）。
        match &self.signer {
            Some(signer) => signer.sign_card(&card),
            None => card,
        }
    }
}

/// 卡片装配参数（纯数据）：单测据此直接断言 securitySchemes 填充语义。
pub(crate) struct AgentCardParams {
    name: String,
    description: String,
    endpoint: String,
    capabilities: AgentCapabilities,
    skills: Vec<AgentSkill>,
    auth_required: bool,
}

/// 按官方 AgentCard 规范装配卡片：认证开启时声明 bearer securitySchemes 与
/// securityRequirements（第三方标准客户端据此知道调用需携带令牌）。
///
/// 能力声明由本实现恒定提供（端点始终装配）：`pushNotifications`（push config
/// CRUD + 终态 webhook，阶段 6 P2）、`extendedAgentCard`（`/a2a/extendedAgentCard`
/// 认证扩展卡，阶段 6 P2）——与 `streaming` 一致由服务端实际能力决定。
pub(crate) fn build_agent_card(p: &AgentCardParams) -> AgentCard {
    let mut capabilities = p.capabilities.clone();
    capabilities.push_notifications = Some(true);
    capabilities.extended_agent_card = Some(true);
    let mut builder = AgentCard::builder()
        .name(p.name.clone())
        .description(p.description.clone())
        .url(p.endpoint.clone())
        .version("1.0.0".to_string())
        .capabilities(capabilities)
        .skills(p.skills.clone());
    if p.auth_required {
        let mut schemes = HashMap::new();
        schemes.insert(
            "bearer".to_string(),
            SecurityScheme::http(
                "bearer".to_string(),
                None,
                Some("Ava instance A2A shared token (AVA_A2A_TOKEN)".to_string()),
            ),
        );
        builder = builder.security_schemes(schemes);
        let mut requirement = HashMap::new();
        requirement.insert("bearer".to_string(), Vec::new());
        builder = builder.security(vec![requirement]);
    }
    builder.build()
}

/// 卡片信息提供者（阶段 6 P2）：适配 a2a-rs `AgentInfoProvider` 端口，为
/// `JsonRpcAdapter` 供给基础卡与认证扩展卡。卡源为装配侧闭包（每次现取
/// `ServerA2aHandler::agent_card`，含登录身份/技能/签名最新状态）。
///
/// 官方语义：`get_authenticated_extended_card` 是「认证后才可见」的扩展卡；
/// ava 的鉴权由 `/a2a` 面统一 Bearer 中间件承担（fail-open），端点本体不再
/// 二次鉴权，扩展卡 = 基础卡全集（skills/extensions/signatures 单源）。
pub struct AvaAgentInfo {
    card_source: Arc<dyn Fn() -> AgentCard + Send + Sync>,
}

impl AvaAgentInfo {
    pub fn new(card_source: impl Fn() -> AgentCard + Send + Sync + 'static) -> Self {
        Self {
            card_source: Arc::new(card_source),
        }
    }

    fn card(&self) -> AgentCard {
        (self.card_source)()
    }
}

#[async_trait]
impl AgentInfoProvider for AvaAgentInfo {
    async fn get_agent_card(&self) -> Result<AgentCard, A2AError> {
        Ok(self.card())
    }

    async fn get_authenticated_extended_card(&self) -> Result<AgentCard, A2AError> {
        Ok(self.card())
    }
}

#[async_trait]
impl AsyncMessageHandler for ServerA2aHandler {
    async fn process_message(
        &self,
        task_id: &str,
        message: &Message,
        ctx: &RequestContext,
    ) -> Result<Task, A2AError> {
        // 解析任务 id / 上下文 id。
        let tid = task_id.parse()?;
        let cid = ctx
            .session_id()
            .map(str::parse)
            .transpose()?
            .unwrap_or_else(ava_a2a::ContextId::generate);

        // 任务不存在则创建。
        if !self.storage.exists(&tid).await? {
            self.storage.create(&tid, &cid).await?;
        }

        // 立即置为 Working 并返回（流式：客户端可立即订阅 SSE）。
        let task = self
            .storage
            .update_status(&tid, TaskState::Working, Some(message.clone()))
            .await?;

        // 业务执行委托给 AvaAgentExecutor（官方 AgentExecutor 语境）：后台驱动
        // 主智能体 + 广播增量 + 落最终状态。认证 principal（调用方身份）随行
        // 贯通（阶段 2 管道；真实身份 metadata.sender 在阶段 3 处理）。
        let executor = self.executor.clone();
        let run_task_id = task_id.to_string();
        let run_message = message.clone();
        let run_caller = ctx.caller().map(str::to_string);
        tokio::spawn(async move {
            executor
                .execute(&run_task_id, &run_message, run_caller.as_deref())
                .await;
        });

        Ok(task)
    }
}

/// A2A 业务执行器（命名对齐官方 `AgentExecutor`）：把收到的 A2A 消息投递给
/// 本实例主智能体，并把执行过程转成 A2A 事件流。
///
/// 职责边界对齐官方教程：`execute` 只做业务决策与事件产出（会话归属、文本投递、
/// 增量转发、终态回复）；任务状态机与订阅面由装配侧的 `JsonRpcAdapter` +
/// `InMemoryStreamingHandler`（官方 TaskStore / EventQueue 语境）承载。
#[derive(Clone)]
pub struct AvaAgentExecutor {
    /// 会话服务：驱动主 agent 完整执行循环。
    sessions: Arc<SessionService>,
    /// 共享的流式后端（官方 EventQueue 广播面）：执行期间把引擎增量事件转发给
    /// A2A 订阅者（SSE）。
    streaming: Arc<dyn ava_a2a::AsyncStreamingHandler>,
    /// 任务存储（官方 TaskStore 语境）：执行终态落库（Completed/Failed）。
    storage: InMemoryTaskStorage,
    /// A2A context_id → 主 agent 会话 id 映射，实现多轮对话上下文延续。
    /// 同一 context（官方 contextId 归组语义）复用同一会话。**持久化到 JSON**，
    /// 重启后映射不丢失，外部实例续发消息仍能衔接同一主 agent 会话。
    ///
    /// 按分区 uid 键控（`None` 为匿名公共根）：登录座位与匿名会话互不串用，
    /// 切号后各自读取自己的映射文件。
    context_maps: Arc<Mutex<HashMap<Option<String>, Arc<ContextSessionMap>>>>,
    /// 当前座位槽：A2A 会话归属显式读座位，不读进程级当前用户；
    /// 未登录时回退公共根（匿名会话）。
    seat: Arc<SeatSlot>,
    /// 当前激活工作空间路径（全局共享状态）。A2A 会话缺省落在激活工作空间，
    /// 与前端当前打开的项目一致；未设置时回退到 SessionService 默认工作空间根。
    active_workspace: Arc<RwLock<Option<String>>>,
    /// 边车数据目录：技能路由（阶段 6 P1）据此定位全局技能目录。
    data_dir: PathBuf,
    /// 裁决回填端口（阶段 4 input-required 闭环）：`None` 时审批/提问维持现行为
    /// （引擎 600s 超时拒绝后正常收束），不挂起任务。
    backfill: Option<Arc<dyn A2aDecisionSink>>,
    /// InputRequired 挂起登记表：task_key（context）→ 挂起条目（超时清扫）。
    suspended: SuspendedInputs,
}

impl AvaAgentExecutor {
    fn new(
        sessions: Arc<SessionService>,
        streaming: Arc<dyn ava_a2a::AsyncStreamingHandler>,
        storage: InMemoryTaskStorage,
        active_workspace: Arc<RwLock<Option<String>>>,
        data_dir: PathBuf,
        seat: Arc<SeatSlot>,
    ) -> Self {
        let executor = AvaAgentExecutor {
            sessions,
            streaming,
            storage,
            // 按分区懒加载（首次使用时读座位分区）：构造期不解析用户，避免启动
            // 时序（先起边车后登录）绑定空座位。
            context_maps: Arc::new(Mutex::new(HashMap::new())),
            seat,
            active_workspace,
            data_dir,
            backfill: None,
            suspended: SuspendedInputs::default(),
        };
        // 挂起超时清扫（阶段 4）：InputRequired 任务超过阈值 → Failed，防 TaskStore 泄漏。
        let sweeper = executor.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(INPUT_REQUIRED_SWEEP_INTERVAL);
            tick.tick().await; // 首个 tick 立即返回，跳过。
            loop {
                tick.tick().await;
                sweeper.sweep_expired(Instant::now()).await;
            }
        });
        executor
    }

    /// 当前请求使用的分区：已登录取座位分区，未登录回退公共根（匿名会话）。
    fn partition(&self) -> UserPartition {
        match self.seat.current() {
            Some(seat) => seat.partition().clone(),
            None => UserPartition::public(&self.data_dir),
        }
    }

    /// 按分区键控的 A2A 上下文映射（同 uid 复用一份；匿名槽独立）。
    fn context_map(&self, partition: &UserPartition) -> Arc<ContextSessionMap> {
        let key = partition.uid().map(str::to_string);
        let mut maps = self
            .context_maps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            maps.entry(key)
                .or_insert_with(|| Arc::new(ContextSessionMap::load(partition))),
        )
    }

    /// 执行一条 A2A 消息：解析 context 会话归属 → 投递主智能体 → 增量广播 →
    /// 落最终状态（终态语义：模型错误或空回复落 Failed，其余 Completed）。
    ///
    /// `caller` 是认证中间件贯通下来的 principal id（`X-Ava-Instance-Id` 头）。
    /// 阶段 3：来源身份走回退链 `metadata.sender` → caller，注入文本来源标记。
    /// 阶段 4：消息携带 `metadata.a2a_reply`（裁决载荷）时走续发恢复路径。
    async fn execute(&self, task_id: &str, message: &Message, caller: Option<&str>) {
        tracing::info!(
            task_id = %task_id,
            context_id = %message.context_id,
            caller = caller.unwrap_or("anonymous"),
            "A2A executor: dispatching message to agent session"
        );

        // 来源身份（回退链：metadata.sender → 认证头 caller）：`external` 是阶段 2
        // 的匿名兜底值，不算真实身份，跳过。
        let sender = sender_from_metadata(message).or_else(|| {
            caller
                .filter(|id| *id != "external" && !id.is_empty())
                .map(|id| (id.to_string(), id.to_string()))
        });

        // 同一 context（官方 contextId 归组语义）复用同一主 agent 会话；context
        // 缺省时退化为任务级（每任务独立会话）。
        let task_key = if message.context_id.is_empty() {
            task_id.to_string()
        } else {
            message.context_id.clone()
        };

        // 取（或首次创建）对应主 agent 会话，用真实会话 id 驱动执行。
        // 分区按当前座位解析（未登录回退公共根），会话与映射同源，避免跨用户串用。
        let partition = self.partition();
        let context_map = self.context_map(&partition);
        let session_id = {
            let hit = context_map.get(&task_key);
            match hit {
                Some(id) => id,
                None => {
                    // 缺省落在当前激活工作空间（与前端打开的项目一致）；未设置则交
                    // 由 SessionService 回退到默认工作空间根。
                    let workspace = self.active_workspace.read().await.clone();
                    let id = self
                        .sessions
                        .create(&partition, workspace.as_deref(), "a2a")
                        .await
                        .map(|info| info.id)
                        .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string());
                    context_map.insert(task_key.clone(), id.clone());
                    id
                }
            }
        };

        // 溯源 + 审批标注：记录该 context 最近一次调用方身份摘要（`name(instance_id)`）。
        // 「A2A 来源」身份随行本轮运行上下文——广播漏斗据此给本轮审批请求补
        // `source_agent_id`（前端审批卡展示「来自实例 X」），本轮收束后清除。
        let badge = sender
            .as_ref()
            .map(|(instance_id, name)| format!("{name}({instance_id})"));
        if let Some(summary) = &badge {
            context_map.record_sender(&task_key, summary.clone());
        }

        // 阶段 4：裁决载荷续发——经回填通道解除挂起（不作为普通文本轮次）。
        if let Some(reply) = a2a_reply_from_metadata(message) {
            self.resume(task_id, &task_key, reply).await;
            return;
        }

        if let Some(summary) = &badge {
            self.sessions.set_a2a_sender(&session_id, summary.clone());
        }

        // 提取消息文本（多段拼接），并在有身份时前置来源标记行（对齐团队插话
        // 纪律的来源标签形态；无身份不注入，行为不变）。
        let text = message
            .parts
            .iter()
            .filter_map(|p| p.get_text())
            .collect::<Vec<_>>()
            .join("\n");
        let text = match sender_tag(sender.as_ref()) {
            Some(tag) => format!("{tag}\n{text}"),
            None => text,
        };

        // 阶段 6 P1：技能路由——`metadata.skill` 命中本地技能时注入说明前缀
        // （调用方经 `A2aSendMessage` 的 `skill` 参数路由）；未命中或未指定时
        // 行为不变。
        let text = match skill_from_metadata(message) {
            Some(skill) => {
                let workspace = self.active_workspace.read().await.clone();
                match skill_route_prefix(&skill, &self.data_dir, workspace.as_deref()) {
                    Some(prefix) => format!("{prefix}\n{text}"),
                    None => text,
                }
            }
            None => text,
        };

        // 对端 context_id（官方语境）：随每帧状态更新回传。
        let context_id = message.context_id.clone();

        // 订阅引擎事件流（`send` 会在后台广播全部事件，含 AssistantDelta 增量）。
        // 程序化路径（A2A 无请求身份上下文）：座位分区解析（显式化）。
        let partition = self.sessions.partition_for_current();
        let mut events = self.sessions.subscribe(&partition, &session_id).await.ok();

        // 用 `send` 触发回合：它 spawn 消费事件流并广播到会话 broadcast，
        // 区别于不广播的 `run_and_wait`，从而能捕获 AssistantDelta 流式增量。
        let sent = self
            .sessions
            .send(
                &partition,
                &session_id,
                text,
                /*model*/ None,
                /*reasoning_effort*/ None,
                /*directive*/ None,
                /*attachments*/ Vec::new(),
                /*mentions*/ Vec::new(),
                /*context*/ None,
                /*force*/ false,
            )
            .await;
        if let Err(e) = &sent {
            self.broadcast_failed(task_id, &context_id, format!("发送失败: {e}"))
                .await;
        } else {
            // 事件转发收束：增量广播 → 挂起（InputRequired）/ 终态。
            self.drive_turn(task_id, &context_id, &task_key, &session_id, &mut events)
                .await;
        }
        // 本轮收束：清除 A2A 来源标注（不影响同会话手动输入轮）。
        if badge.is_some() {
            self.sessions.clear_a2a_sender(&session_id);
        }
    }

    /// 续发恢复（阶段 4）：按挂起条目回填裁决 → 引擎解除 await 继续本轮 →
    /// 订阅转发事件至本轮终态（终态落**新任务**，旧挂起任务置 Canceled）。
    async fn resume(&self, task_id: &str, task_key: &str, reply: A2aReplyPayload) {
        let context_id = task_key.to_string();
        let Some(entry) = self.suspended.remove(task_key) else {
            self.broadcast_failed(
                task_id,
                &context_id,
                "该 context 无挂起的裁决点（可能已恢复或已超时），裁决被丢弃".to_string(),
            )
            .await;
            return;
        };
        let Some(sink) = self.backfill.as_ref() else {
            self.broadcast_failed(
                task_id,
                &context_id,
                "A2A 裁决回填通道未配置，无法恢复挂起任务".to_string(),
            )
            .await;
            return;
        };

        // 先订阅事件流（不漏解除 await 后的早期事件），再回填。
        let partition = self.sessions.partition_for_current();
        let mut events = self
            .sessions
            .subscribe(&partition, &entry.session_id)
            .await
            .ok();
        let matched = dispatch_backfill(sink.as_ref(), &plan_resume(Some(&entry), &reply)).await;
        if !matched {
            self.broadcast_failed(
                task_id,
                &context_id,
                format!(
                    "裁决回填未命中（request_id {} 已超时或不存在）",
                    reply.request_id
                ),
            )
            .await;
            return;
        }

        // 旧挂起任务置 Canceled（已由新任务接管，防 InputRequired 永挂泄漏）。
        if let Ok(old_tid) = entry.task_id.parse::<ava_a2a::TaskId>() {
            let _ = self
                .storage
                .update_status(
                    &old_tid,
                    TaskState::Canceled,
                    Some(
                        Message::builder()
                            .role(Role::Agent)
                            .parts(vec![Part::text(
                                "已由同 context 的续发消息接管".to_string(),
                            )])
                            .message_id(uuid::Uuid::new_v4().to_string())
                            .task_id(entry.task_id.clone())
                            .context_id(context_id.clone())
                            .build(),
                    ),
                )
                .await;
        }

        // A2A 来源标注随续发轮恢复（该 context 最近一次调用方身份）：续发轮
        // 内的新审批请求继续带「来自实例 X」徽标，收束后清除。
        let badge = self.context_map(&self.partition()).get_sender(task_key);
        if let Some(summary) = &badge {
            self.sessions
                .set_a2a_sender(&entry.session_id, summary.clone());
        }

        // 驱动转发至本轮终态（落新任务）。
        self.drive_turn(
            task_id,
            &context_id,
            task_key,
            &entry.session_id,
            &mut events,
        )
        .await;
        if badge.is_some() {
            self.sessions.clear_a2a_sender(&entry.session_id);
        }
    }

    /// 单轮事件转发与收束：AssistantDelta 增量广播；审批/提问请求事件在配置了
    /// 回填通道时挂起为 `InputRequired`（final=false，任务留在 TaskStore 不落
    /// 终态）并返回挂起条目；RunEnd 落终态（返回 `None`）。
    async fn drive_turn(
        &self,
        task_id: &str,
        context_id: &str,
        task_key: &str,
        session_id: &str,
        events: &mut Option<tokio::sync::broadcast::Receiver<SessionEvent>>,
    ) -> Option<SuspendedInput> {
        let tid = task_id
            .parse()
            .unwrap_or_else(|_| ava_a2a::TaskId::generate());
        let mut accumulated = String::new();
        let mut final_reply = String::new();
        // 阶段 5：本轮交付文件坐标收集（`Present` 工具成功宣告，可靠来源）。
        let mut deliverables: Vec<PresentedFileRef> = Vec::new();
        // 模型错误轮：终态必须落 Failed（错误文本仅作为失败回复体返回对端）。
        let mut run_failed = false;
        if let Some(events) = events.as_mut() {
            while let Ok(ev) =
                tokio::time::timeout(std::time::Duration::from_secs(300), events.recv()).await
            {
                match ev {
                    Ok(SessionEvent::AssistantDelta { text }) => {
                        accumulated.push_str(&text);
                        // 转发增量状态更新（Working + 增量文本）。
                        let _ = self
                            .streaming
                            .broadcast_status_update(
                                task_id,
                                TaskStatusUpdateEvent {
                                    task_id: task_id.to_string(),
                                    context_id: context_id.to_string(),
                                    kind: "status-update".to_string(),
                                    status: TaskStatus::new(
                                        TaskState::Working,
                                        Some(
                                            Message::builder()
                                                .role(Role::Agent)
                                                .parts(vec![Part::text(text.clone())])
                                                .message_id(uuid::Uuid::new_v4().to_string())
                                                .task_id(task_id.to_string())
                                                .context_id(context_id.to_string())
                                                .build(),
                                        ),
                                    ),
                                    metadata: None,
                                },
                            )
                            .await;
                    }
                    Ok(SessionEvent::AssistantMessage { text, .. }) => {
                        final_reply = text;
                    }
                    Ok(SessionEvent::PermissionRequired { request }) => {
                        // 阶段 4：审批请求 → 挂起为 InputRequired（无回填通道 /
                        // 无 request_id 时维持现行为，等引擎 600s 超时拒绝）。
                        if let Some(entry) = self
                            .suspend_for_approval(
                                task_id, context_id, task_key, session_id, &request,
                            )
                            .await
                        {
                            return Some(entry);
                        }
                    }
                    Ok(SessionEvent::QuestionRequested {
                        message,
                        tool_call_id,
                        ..
                    }) => {
                        // 阶段 4：提问请求 → 挂起为 InputRequired（同上）。
                        if let Some(entry) = self
                            .suspend_for_question(
                                task_id,
                                context_id,
                                task_key,
                                session_id,
                                &message,
                                &tool_call_id,
                            )
                            .await
                        {
                            return Some(entry);
                        }
                    }
                    Ok(SessionEvent::DeliverablesPresented { files, .. }) => {
                        // 阶段 5：交付文件坐标随事件流抵达（仅记坐标不复制内容）。
                        deliverables.extend(files);
                    }
                    Ok(SessionEvent::RunEnd {
                        outcome, errors, ..
                    }) => {
                        // run 终态单帧：模型错误终态取 errors 详情，其余正常收束。
                        if outcome == "model_error" {
                            if let Some(errors) = errors {
                                final_reply = errors.join("\n");
                            }
                            run_failed = true;
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }

        // 兜底取最终回复（若事件流未捕获到完整消息）。
        if final_reply.is_empty() {
            let partition = self.sessions.partition_for_current();
            final_reply = self
                .sessions
                .run_and_wait(&partition, session_id, String::new())
                .await
                .unwrap_or_default();
        }
        if final_reply.is_empty() && !accumulated.is_empty() {
            final_reply = accumulated;
        }

        let state = if run_failed || final_reply.is_empty() {
            TaskState::Failed
        } else {
            TaskState::Completed
        };

        // 阶段 5：Artifact 交换——Completed 且有产出时先广播产物事件
        // （lastChunk=true），再落终态（官方流式契约：产物先于 settling 状态帧
        // 到达订阅方）；无产出不广播，与现状兼容。
        if state == TaskState::Completed {
            let artifacts = build_artifacts(task_id, &deliverables, &final_reply);
            broadcast_artifacts(self.streaming.as_ref(), task_id, context_id, artifacts).await;
        }

        let reply = Message::builder()
            .role(Role::Agent)
            .parts(vec![Part::text(final_reply)])
            .message_id(uuid::Uuid::new_v4().to_string())
            .task_id(task_id.to_string())
            .context_id(context_id.to_string())
            .build();

        // 落最终状态并广播（结束 SSE 订阅）；终态事件投递 push webhook（P2）。
        let _ = self
            .storage
            .update_status(&tid, state, Some(reply.clone()))
            .await;
        let event = TaskStatusUpdateEvent {
            task_id: task_id.to_string(),
            context_id: context_id.to_string(),
            kind: "status-update".to_string(),
            status: TaskStatus::new(state, Some(reply)),
            metadata: None,
        };
        let _ = self
            .streaming
            .broadcast_status_update(task_id, event.clone())
            .await;
        self.notify_push_status(task_id, &event).await;
        None
    }

    /// 终态事件投递 push notification webhook（阶段 6 P2，best-effort）：经
    /// 存储的注册表（`InMemoryTaskStorage::push_notifier` → SDK
    /// `HttpPushNotificationSender`）POST 事件到任务登记的 config.url（头部
    /// 按 config.token 附 Bearer）；无登记配置为 no-op，投递失败仅告警——
    /// webhook 不可达不影响任务终态。
    async fn notify_push_status(&self, task_id: &str, event: &TaskStatusUpdateEvent) {
        if let Err(e) = self
            .storage
            .push_notifier()
            .notify_status(task_id, event)
            .await
        {
            tracing::warn!(
                task_id = %task_id,
                error = %e,
                "A2A push webhook 投递失败（best-effort）"
            );
        }
    }

    /// 审批请求挂起：登记条目 + 广播 InputRequired（final=false）。返回登记的条目。
    async fn suspend_for_approval(
        &self,
        task_id: &str,
        context_id: &str,
        task_key: &str,
        session_id: &str,
        request: &PermissionRequest,
    ) -> Option<SuspendedInput> {
        let request_id = request
            .tool_call_id
            .as_deref()
            .filter(|id| !id.is_empty())?;
        self.backfill.as_ref()?;
        let question = approval_prompt_text(request);
        let entry = SuspendedInput {
            task_id: task_id.to_string(),
            session_id: session_id.to_string(),
            request_id: request_id.to_string(),
            kind: InputKind::Approval,
            suspended_at: Instant::now(),
        };
        self.suspended.insert(task_key.to_string(), entry.clone());
        self.emit_input_required(task_id, context_id, &question, "approval", request_id)
            .await;
        Some(entry)
    }

    /// 提问请求挂起：同 [`Self::suspend_for_approval`]，类别为 `question`。
    async fn suspend_for_question(
        &self,
        task_id: &str,
        context_id: &str,
        task_key: &str,
        session_id: &str,
        message: &str,
        tool_call_id: &str,
    ) -> Option<SuspendedInput> {
        let request_id = (!tool_call_id.is_empty()).then(|| tool_call_id.to_string())?;
        self.backfill.as_ref()?;
        let entry = SuspendedInput {
            task_id: task_id.to_string(),
            session_id: session_id.to_string(),
            request_id,
            kind: InputKind::Question,
            suspended_at: Instant::now(),
        };
        self.suspended.insert(task_key.to_string(), entry.clone());
        self.emit_input_required(task_id, context_id, message, "question", tool_call_id)
            .await;
        Some(entry)
    }

    /// 广播 `InputRequired`（final=false）：先落库（阻塞式 SendMessage 的服务端
    /// 等待读库），再广播状态更新（`is_interrupted` 状态解除等待，任务留在
    /// TaskStore 非终态）。
    async fn emit_input_required(
        &self,
        task_id: &str,
        context_id: &str,
        question: &str,
        kind: &str,
        request_id: &str,
    ) {
        let tid = task_id
            .parse()
            .unwrap_or_else(|_| ava_a2a::TaskId::generate());
        let message = Message::builder()
            .role(Role::Agent)
            .parts(vec![Part::text(question.to_string())])
            .message_id(uuid::Uuid::new_v4().to_string())
            .task_id(task_id.to_string())
            .context_id(context_id.to_string())
            .metadata(input_required_metadata(kind, request_id))
            .build();
        // 顺序关键：先写库再广播（等待方 settle 后读库得 InputRequired）。
        let _ = self
            .storage
            .update_status(&tid, TaskState::InputRequired, Some(message.clone()))
            .await;
        let _ = self
            .streaming
            .broadcast_status_update(
                task_id,
                TaskStatusUpdateEvent {
                    task_id: task_id.to_string(),
                    context_id: context_id.to_string(),
                    kind: "status-update".to_string(),
                    status: TaskStatus::new(TaskState::InputRequired, Some(message)),
                    metadata: None,
                },
            )
            .await;
    }

    /// 广播 Failed 终态（发送失败 / 恢复失败等异常收束）。
    async fn broadcast_failed(&self, task_id: &str, context_id: &str, reason: String) {
        let tid = task_id
            .parse()
            .unwrap_or_else(|_| ava_a2a::TaskId::generate());
        let reply = Message::builder()
            .role(Role::Agent)
            .parts(vec![Part::text(reason)])
            .message_id(uuid::Uuid::new_v4().to_string())
            .task_id(task_id.to_string())
            .context_id(context_id.to_string())
            .build();
        let _ = self
            .storage
            .update_status(&tid, TaskState::Failed, Some(reply.clone()))
            .await;
        let event = TaskStatusUpdateEvent {
            task_id: task_id.to_string(),
            context_id: context_id.to_string(),
            kind: "status-update".to_string(),
            status: TaskStatus::new(TaskState::Failed, Some(reply)),
            metadata: None,
        };
        let _ = self
            .streaming
            .broadcast_status_update(task_id, event.clone())
            .await;
        self.notify_push_status(task_id, &event).await;
    }

    /// 挂起超时清扫：过期的 InputRequired 任务落 Failed（防 TaskStore 泄漏）。
    /// 审批/提问本身按既有策略（引擎 600s 自动拒绝 / 提问无限等待），不额外拒绝。
    async fn sweep_expired(&self, now: Instant) {
        for entry in self.suspended.take_expired(now) {
            let tid = entry
                .task_id
                .parse()
                .unwrap_or_else(|_| ava_a2a::TaskId::generate());
            let reason = format!(
                "等待输入超时（超过 {} 分钟），任务失败",
                INPUT_REQUIRED_TIMEOUT.as_secs() / 60
            );
            let reply = Message::builder()
                .role(Role::Agent)
                .parts(vec![Part::text(reason)])
                .message_id(uuid::Uuid::new_v4().to_string())
                .task_id(entry.task_id.clone())
                .context_id(entry.task_id.clone())
                .build();
            let _ = self
                .storage
                .update_status(&tid, TaskState::Failed, Some(reply.clone()))
                .await;
            let event = TaskStatusUpdateEvent {
                task_id: entry.task_id.clone(),
                context_id: entry.task_id.clone(),
                kind: "status-update".to_string(),
                status: TaskStatus::new(TaskState::Failed, Some(reply)),
                metadata: None,
            };
            let _ = self
                .streaming
                .broadcast_status_update(&entry.task_id, event.clone())
                .await;
            self.notify_push_status(&entry.task_id, &event).await;
        }
    }
}

// —— 阶段 5：Artifact 交换（官方 TaskArtifactUpdateEvent 模式）——

/// 单轮产出收集 → 官方 [`Artifact`] 列表。
///
/// 来源优先级（勘察结论）：交付文件坐标（`Present` 工具成功后 sink 广播的
/// `DeliverablesPresented`，含绝对路径 + 展示路径 + 描述，事件流内可靠可得）；
/// 无交付文件时兜底最终回复文本（`final-response` text artifact）；两者皆无
/// 返回空（调用方不广播，与现状兼容）。
///
/// `artifact_id` 稳定可引用：`a2a-{task_id}-{序号}`（兜底产物为
/// `a2a-{task_id}-final`）；`name` 取展示路径文件名或 `final-response`。
fn build_artifacts(
    task_id: &str,
    deliverables: &[PresentedFileRef],
    final_reply: &str,
) -> Vec<Artifact> {
    let mut artifacts: Vec<Artifact> = deliverables
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let name = file
                .display
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())
                .unwrap_or(&file.display)
                .to_string();
            let text = match &file.description {
                Some(desc) => format!("{}：{}（{}）", file.display, desc, file.path),
                None => format!("{}（{}）", file.display, file.path),
            };
            Artifact {
                artifact_id: format!("a2a-{task_id}-{index}"),
                name,
                description: file
                    .description
                    .clone()
                    .unwrap_or_else(|| "交付文件".to_string()),
                parts: vec![Part::text(text)],
                metadata: None.into(),
                extensions: Vec::new(),
                ..Default::default()
            }
        })
        .collect();
    if artifacts.is_empty() && !final_reply.is_empty() {
        artifacts.push(Artifact {
            artifact_id: format!("a2a-{task_id}-final"),
            name: "final-response".to_string(),
            description: "最终回复文本".to_string(),
            parts: vec![Part::text(final_reply.to_string())],
            metadata: None.into(),
            extensions: Vec::new(),
            ..Default::default()
        });
    }
    artifacts
}

/// 广播产物事件（官方 EventQueue 产物面）：每产物一帧
/// `TaskArtifactUpdateEvent`（完整产物，`lastChunk=true`）。产物为空不广播。
async fn broadcast_artifacts(
    streaming: &dyn ava_a2a::AsyncStreamingHandler,
    task_id: &str,
    context_id: &str,
    artifacts: Vec<Artifact>,
) {
    for artifact in artifacts {
        let _ = streaming
            .broadcast_artifact_update(
                task_id,
                TaskArtifactUpdateEvent {
                    task_id: task_id.to_string(),
                    context_id: context_id.to_string(),
                    kind: "artifact-update".to_string(),
                    append: None,
                    last_chunk: Some(true),
                    metadata: None,
                    artifact,
                },
            )
            .await;
    }
}

/// 从消息 metadata 解析发送方身份（阶段 3 回退链第一级）：
/// `metadata.sender = {instance_id, name}`，缺 name 时以 instance_id 充当。
fn sender_from_metadata(message: &Message) -> Option<(String, String)> {
    // Message.metadata 为 buffa MessageField（SDK proto 可选字段），as_option 取真实是否设置。
    let metadata = message.metadata.as_option()?;
    let json = serde_json::to_value(metadata).ok()?;
    let sender = json.get("sender")?;
    let instance_id = sender.get("instance_id")?.as_str()?.to_string();
    if instance_id.is_empty() {
        return None;
    }
    let name = sender
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(&instance_id)
        .to_string();
    Some((instance_id, name))
}

/// 来源标记行（对齐团队插话纪律的来源标签形态）：无身份时 `None`（不注入）。
fn sender_tag(sender: Option<&(String, String)>) -> Option<String> {
    sender.map(|(instance_id, name)| format!("[A2A 来源：{name}({instance_id})]"))
}

/// 从消息 metadata 解析技能路由目标（阶段 6 P1）：`metadata.skill`
/// （技能 id/名称），空白视为未指定。
fn skill_from_metadata(message: &Message) -> Option<String> {
    let metadata = message.metadata.as_option()?;
    let json = serde_json::to_value(metadata).ok()?;
    let skill = json.get("skill")?.as_str()?.trim();
    if skill.is_empty() {
        return None;
    }
    Some(skill.to_string())
}

/// 技能路由前缀（阶段 6 P1 最小通路）：命中本地技能时返回注入文本
/// （`[A2A 技能路由：…]` + SKILL.md frontmatter 说明 + 位置）；未命中返回
/// `None`（行为不变）。扫描目录与 `SkillsManager` 一致：全局 + 工作区
/// `.agents/skills` + `.ava/skills`（后扫者优先，同名项目级覆盖全局）。
fn skill_route_prefix(skill: &str, data_dir: &Path, workspace: Option<&str>) -> Option<String> {
    let mut dirs = vec![crate::utils::paths::skills_dir(data_dir)];
    if let Some(ws) = workspace.map(str::trim).filter(|w| !w.is_empty()) {
        let ws = Path::new(ws);
        dirs.push(ws.join(".agents").join("skills"));
        dirs.push(ws.join(".ava").join("skills"));
    }
    let loader = SkillLoader::new(dirs);
    let found = loader.get(skill)?;
    Some(format!(
        "[A2A 技能路由：{}]\n技能说明：{}\n技能位置：{}",
        found.name, found.description, found.path
    ))
}

// —— 阶段 4：input-required 交互闭环（挂起 / 恢复 / 超时）——

/// InputRequired 挂起超时阈值：超过后任务落 Failed（防 TaskStore 泄漏）。
const INPUT_REQUIRED_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// 挂起清扫间隔。
const INPUT_REQUIRED_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// 挂起输入类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputKind {
    /// 工具审批（`PermissionRequired`，回填走 `WsApprover::reply`）。
    Approval,
    /// 提问回答（`QuestionRequested`，回填走 `WsQuestionAsker::answer`）。
    Question,
}

/// InputRequired 挂起条目：引擎里等待裁决的请求点（任务 → request_id）。
#[derive(Debug, Clone)]
struct SuspendedInput {
    /// 挂起的任务（InputRequired 状态持有者；恢复后置 Canceled）。
    task_id: String,
    /// 引擎会话 id（恢复转发订阅用）。
    session_id: String,
    /// 回填键（tool_call_id）。
    request_id: String,
    kind: InputKind,
    /// 挂起时刻（超时清扫）。
    suspended_at: Instant,
}

/// InputRequired 挂起登记表：task_key（context）→ 条目。
/// 每 context 至多一个挂起点（引擎单轮单请求；新请求覆盖前登记由恢复路径收敛）。
#[derive(Default, Clone)]
struct SuspendedInputs {
    inner: Arc<Mutex<HashMap<String, SuspendedInput>>>,
}

impl SuspendedInputs {
    fn insert(&self, key: String, entry: SuspendedInput) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, entry);
    }

    fn remove(&self, key: &str) -> Option<SuspendedInput> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key)
    }

    /// 移除并返回过期条目（`now` 注入便于测试）。
    fn take_expired(&self, now: Instant) -> Vec<SuspendedInput> {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut expired = Vec::new();
        map.retain(|_, e| {
            if now.duration_since(e.suspended_at) >= INPUT_REQUIRED_TIMEOUT {
                expired.push(e.clone());
                false
            } else {
                true
            }
        });
        expired
    }
}

/// 续发裁决载荷（对端写入 `metadata.a2a_reply = {request_id, decision}`）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct A2aReplyPayload {
    request_id: String,
    decision: String,
}

/// 从消息 metadata 解析续发裁决载荷（阶段 4 续发识别）。
fn a2a_reply_from_metadata(message: &Message) -> Option<A2aReplyPayload> {
    let metadata = message.metadata.as_option()?;
    let json = serde_json::to_value(metadata).ok()?;
    let reply = json.get("a2a_reply")?;
    let request_id = reply.get("request_id")?.as_str()?.to_string();
    let decision = reply.get("decision")?.as_str()?.to_string();
    if request_id.is_empty() || decision.is_empty() {
        return None;
    }
    Some(A2aReplyPayload {
        request_id,
        decision,
    })
}

/// 续发恢复计划：从挂起条目 + 裁决载荷推导回填动作（纯函数，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResumePlan {
    /// 审批裁决回填（`approve` → Once 放行；其余 → Deny）。
    ReplyApproval { request_id: String, approve: bool },
    /// 提问回答回填（decision 文本即答案）。
    AnswerQuestion { request_id: String, answer: String },
    /// 无挂起条目（该 context 没有等待中的裁决点）。
    NoPending,
}

/// 由挂起条目 + 裁决载荷推导回填动作。
fn plan_resume(entry: Option<&SuspendedInput>, reply: &A2aReplyPayload) -> ResumePlan {
    let Some(entry) = entry else {
        return ResumePlan::NoPending;
    };
    match entry.kind {
        InputKind::Approval => ResumePlan::ReplyApproval {
            request_id: entry.request_id.clone(),
            approve: reply.decision == "approve",
        },
        InputKind::Question => ResumePlan::AnswerQuestion {
            request_id: entry.request_id.clone(),
            answer: reply.decision.clone(),
        },
    }
}

/// 执行回填动作。返回是否命中挂起项（未命中 = 已超时被引擎拒绝或不存在）。
async fn dispatch_backfill(sink: &dyn A2aDecisionSink, plan: &ResumePlan) -> bool {
    match plan {
        ResumePlan::ReplyApproval {
            request_id,
            approve,
        } => sink.reply_approval(request_id, *approve).await,
        ResumePlan::AnswerQuestion { request_id, answer } => {
            sink.answer_question(request_id, answer.clone()).await
        }
        ResumePlan::NoPending => false,
    }
}

/// A2A 裁决回填端口（阶段 4）：A2A 续发携带的裁决经此解除引擎挂起的
/// 审批/提问 await。装配侧以 `WsApprover`/`WsQuestionAsker` 实现（与前端
/// 裁决同一通道）；测试以内存 mock 实现。
#[async_trait]
pub trait A2aDecisionSink: Send + Sync {
    /// 审批决策回填。返回是否命中挂起项。
    async fn reply_approval(&self, tool_call_id: &str, approve: bool) -> bool;

    /// 提问回答回填（自由文本）。返回是否命中挂起项。
    async fn answer_question(&self, tool_call_id: &str, answer: String) -> bool;
}

/// 生产回填实现：桥接会话级 WS 审批器/提问回填器（前端裁决同一通道），
/// 并同步清理恢复表（与 `/v1/approvals/reply` 行为一致）。
pub struct SessionDecisionSink {
    pub ws_approver: Arc<crate::approval::WsApprover>,
    pub question_asker: Arc<crate::approval::WsQuestionAsker>,
    pub sessions: Arc<SessionService>,
}

#[async_trait]
impl A2aDecisionSink for SessionDecisionSink {
    async fn reply_approval(&self, tool_call_id: &str, approve: bool) -> bool {
        let outcome = if approve {
            ApprovalOutcome::Once
        } else {
            ApprovalOutcome::Deny
        };
        let matched = self.ws_approver.reply(tool_call_id, outcome).await;
        // 同步清理恢复表（陈旧条目一并收敛）+ 广播 `ApprovalResolved` 终态
        // （A2A 代批与前端裁决同一收敛语义，前端卡片同步收起）。
        let owners = self.sessions.resolve_pending_by_call_id(tool_call_id);
        let wire = if matched.is_some() {
            if approve {
                "approved"
            } else {
                "denied"
            }
        } else {
            "cancelled"
        };
        for owner in owners {
            self.sessions.send_session_event(
                &owner,
                SessionEvent::ApprovalResolved {
                    kind: "approval".to_string(),
                    key: tool_call_id.to_string(),
                    outcome: wire.to_string(),
                },
            );
        }
        matched.is_some()
    }

    async fn answer_question(&self, tool_call_id: &str, answer: String) -> bool {
        let matched = self.question_asker.answer(tool_call_id, answer).await;
        let owners = self.sessions.resolve_pending_by_call_id(tool_call_id);
        for owner in owners {
            self.sessions.send_session_event(
                &owner,
                SessionEvent::ApprovalResolved {
                    kind: "question".to_string(),
                    key: tool_call_id.to_string(),
                    outcome: if matched { "answered" } else { "cancelled" }.to_string(),
                },
            );
        }
        matched
    }
}

/// 审批追问文本（工具名 + 参数摘要，参数截断防超长）。
fn approval_prompt_text(request: &PermissionRequest) -> String {
    let args = request.arguments.to_string();
    let truncated: String = args.chars().take(400).collect();
    let truncated = if truncated.len() < args.len() {
        format!("{truncated}…")
    } else {
        truncated
    };
    format!(
        "请求审批调用工具「{}」\n参数：{}",
        request.tool_name, truncated
    )
}

/// InputRequired 状态消息的 metadata：`{ "a2a_input": { "request_id", "kind" } }`
/// （调用方据 request_id 续发裁决）。
fn input_required_metadata(kind: &str, request_id: &str) -> Struct {
    serde_json::from_value(serde_json::json!({
        "a2a_input": { "request_id": request_id, "kind": kind },
    }))
    .unwrap_or_default()
}

/// A2A context_id（官方对话归组语义）→ 主 agent 会话 id 的持久化映射。
///
/// 官方教程中 `contextId` 把同一对话的多轮请求归组；本实例把它映射到内部主 agent
/// 会话 id 实现多轮上下文延续。主 agent 会话内容已由 `SessionService` 以 JSONL
/// 持久化（`projects/<project>/<id>.jsonl`），这里仅持久化「外部 A2A context ↔
/// 内部主 agent 会话」的关联，使实例重启后外部实例续发消息（同 context_id）仍能
/// 复用同一主 agent 会话，多轮对话上下文不中断。
///
/// 落盘为 `<data_dir>/a2a_task_sessions.json`（JSON 数组：key → session_id + last_sender 条目）。
#[derive(Clone)]
struct ContextSessionMap {
    inner: Arc<Mutex<HashMap<String, ContextSessionRecord>>>,
    path: PathBuf,
}

/// 持久化记录（单条）。
#[derive(Serialize, Deserialize)]
struct ContextSessionEntry {
    key: String,
    session_id: String,
    /// 最近一次调用方身份摘要（`name(instance_id)`，溯源用）。
    /// 旧文件条目缺该字段 → 读入 `None`（serde default，向后兼容）。
    #[serde(default)]
    last_sender: Option<String>,
}

/// 内存记录：会话 id + 最近调用方身份。
#[derive(Clone, Default)]
struct ContextSessionRecord {
    session_id: String,
    last_sender: Option<String>,
}

impl ContextSessionMap {
    /// 从分区加载映射；文件不存在时返回空映射（首次启动）。
    fn load(partition: &UserPartition) -> Self {
        Self::load_at(partition.a2a_task_sessions_file())
    }

    /// 从指定文件加载（测试可直接注入临时路径）。
    fn load_at(path: PathBuf) -> Self {
        let inner = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<ContextSessionEntry>>(&b).ok())
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|e| {
                        (
                            e.key,
                            ContextSessionRecord {
                                session_id: e.session_id,
                                last_sender: e.last_sender,
                            },
                        )
                    })
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Mutex::new(inner)),
            path,
        }
    }

    fn get(&self, key: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .map(|r| r.session_id.clone())
    }

    /// 写入会话映射（保留既有 last_sender）并立即落盘。
    fn insert(&self, key: String, session_id: String) {
        {
            let mut map = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(key)
                .and_modify(|r| r.session_id = session_id.clone())
                .or_insert_with(|| ContextSessionRecord {
                    session_id,
                    last_sender: None,
                });
        }
        self.persist();
    }

    /// 记录该 context 最近一次调用方身份摘要（溯源）并落盘。
    fn record_sender(&self, key: &str, sender: String) {
        {
            let mut map = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(record) = map.get_mut(key) {
                record.last_sender = Some(sender);
            }
        }
        self.persist();
    }

    /// 读取该 context 最近一次调用方身份摘要（无记录返回 None）。
    fn get_sender(&self, key: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .and_then(|r| r.last_sender.clone())
    }

    /// 全量落盘（追加式 JSONL 风格：写入 JSON 数组文件，覆盖写以保持最新）。
    fn persist(&self) {
        let entries: Vec<ContextSessionEntry> = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(key, record)| ContextSessionEntry {
                key: key.clone(),
                session_id: record.session_id.clone(),
                last_sender: record.last_sender.clone(),
            })
            .collect();
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&entries) {
            let _ = std::fs::write(&self.path, bytes);
        }
    }
}

#[cfg(test)]
#[path = "a2a_tests.rs"]
mod tests;
