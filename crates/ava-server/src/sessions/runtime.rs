//! 会话运行时（实施计划 S5 / A-5，对齐 openclaw「runtime 持有生命周期、gateway 只做路由」）。
//!
//! [`SessionRuntime`] 持有 busy 互斥表、未决审批表、事件/浏览器广播通道与活跃
//! 会话注册表，并承载回合生命周期方法（submit / interrupt / compact /
//! retry / 续跑恢复；run 编排统一走 run 宿主 `start_run`，M10c-3）；
//! [`super::SessionService`] 收敛为 HTTP 语义门面（CRUD / 装配 / 元信息持久化），
//! 运行时操作经 `self.runtime.xxx(self, …)` 委托。
//!
//! `svc: &SessionService` 回传参数：生命周期方法同时需要门面侧能力
//! （get_or_load_manager / load_meta / router / plugins 等），经参数借用而非
//! 持有引用，避免 Arc 成环（group_chat ↔ service 已有 Weak 先例）。
//! 双方均为不可变借用，可变状态全部经内部锁（Mutex / RwLock）。

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use tokio::sync::broadcast;

use ava_harness::transcript::{next_uuid, UserPartition};
use ava_providers::InputContentBlock;
use ava_telemetry::SessionTraceAnchor;

use super::autotitle::title_from;
use super::messages::{build_media_blocks, build_user_input, media_note};
use super::prompt::{mention_injection, plugin_mention_unavailable, render_plugin_mention};
use super::{AttachmentInput, BusyKind, MentionInput, SendOutcome, SessionMeta};
use crate::bridges::history::{active_chain, items_to_agent_messages};
use crate::session_run::{RunInput, RunSource, SessionEvent, StartOutcome};
use crate::utils::{now_str, parse_plugin_token};

/// 回合提交通道（S5 统一入口 `submit` 的 lane 参数）。
///
/// S6c 起 lane 真实贯通：group 唤醒链路经 `MultiAgentHost` 端口分流至
/// [`SubmitLane::GroupChat`]（对齐 openclaw lanes.ts 的 lane 隔离）；
/// 并发上限 / 嵌套防护等通用策略按 lane 分流在 submit 内落地。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SubmitLane {
    /// 默认通道：用户交互 / 编排唤起的常规回合。
    #[default]
    Default,
    /// 群聊唤醒链路（S6b：GroupChatService 经 MultiAgentHost 端口唤起）。
    GroupChat,
}

/// 全局结算观察者（butler SessionEventSource 回灌，§5.4）：
/// `(session_id, RunEnd 事件)` 同步回调，tap 内自行 spawn 异步工作。
pub type SettleTap = Arc<dyn Fn(&str, &SessionEvent) + Send + Sync>;

/// 全局审批观察者（butler approval_proxy 审批代理，§5.6）：
/// `(session_id, PermissionRequired 事件)` 同步回调，tap 内自行 spawn 异步
/// 组装审批信件投递 butler。tap 自行过滤事件种类（与 [`SettleTap`] 同构）。
pub(crate) type ApprovalTap = Arc<dyn Fn(&str, &SessionEvent) + Send + Sync>;

/// 会话运行时：队列 / busy / 审批表 / 广播通道 / 活跃会话注册表的持有者。
pub(super) struct SessionRuntime {
    /// 事件广播（id → Sender<SessionEvent>）。std 锁：事件适配闭包（同步 Fn，
    /// harness 主循环内调用）无 await 上下文可取。
    pub(super) broadcast: Arc<std::sync::RwLock<HashMap<String, broadcast::Sender<SessionEvent>>>>,
    /// 会话 run 宿主（M10c-3）：sessions 主链路的 run 编排入口，`attach_run_host`
    /// 在启动期装配一次（广播适配含未决审批表维护）。
    pub(super) run_host: std::sync::OnceLock<Arc<crate::session_run::SessionRunHost>>,
    /// 浏览器命令广播（id → Sender<BrowserDispatch>，与事件广播同会话、同 WS 推送）。
    pub(super) browser_broadcast: tokio::sync::RwLock<
        HashMap<String, broadcast::Sender<crate::browser_cmd::BrowserDispatch>>,
    >,
    /// 全局浏览器命令广播（无任何会话 WS 订阅时的兜底通道，`/ws/events` 常驻连接消费）。
    pub(super) global_browser_broadcast: broadcast::Sender<crate::browser_cmd::BrowserDispatch>,
    /// 繁忙会话表（回合进行中 / 手动压缩中，互斥并发压缩与重复触发）；
    /// 值为占用来源，经 `GET /running` 的 `session_phases` 透出供前端区分。
    pub(super) busy_sessions: Arc<std::sync::Mutex<HashMap<String, BusyKind>>>,
    /// 未决审批/提问表（session_id → 事件）：广播 `PermissionRequired` /
    /// `DirectoryRequested` / `QuestionRequested` / `PlanProposed` 时登记，
    /// 回填 / 拒绝 / 回合结束时移除，供 `GET /v1/sessions/{id}/approvals`
    /// 恢复（页面刷新 / WS 重连后审批卡与提问卡不丢失）。
    pub(super) pending_approvals: Arc<std::sync::Mutex<HashMap<String, Vec<SessionEvent>>>>,
    /// 会话 trace 锚点（session_id → 锚点）：create / 恢复路径捕获，run spawn
    /// 时把 run span 挂到会话 trace（一会话一 trace；SpanContext 不序列化）。
    /// Arc 包装：`attach_run_host` 的解析器闭包需跨 'static 持有。
    pub(super) session_anchors: Arc<std::sync::Mutex<HashMap<String, SessionTraceAnchor>>>,
    /// 本轮改动摘要存储（deliverables 一期；log-only，路由经 SessionService
    /// 访问读取；会话删除时清空）。
    pub(super) changes: Arc<crate::session_run::ChangesStore>,
    /// 全局结算观察者集合（butler SessionEventSource 回灌，§5.4；CUA 预览
    /// 回合结束倒计时同挂此扇出）：广播适配闭包在 `RunEnd` 处依次调用全部
    /// tap。惰性挂接（butler 装配晚于 run host 构造），空集合 = 零开销路径。
    pub(super) settle_tap: Arc<std::sync::Mutex<Vec<SettleTap>>>,
    /// 全局审批观察者（butler approval_proxy 审批代理，§5.6）：广播适配闭包
    /// 在 `PermissionRequired` 处调用。OnceLock 惰性回填，未回填 = 零开销路径。
    pub(super) approval_tap: Arc<std::sync::OnceLock<ApprovalTap>>,
    /// 未落盘会话登记表（lazy creation，对齐 dsh unmaterialized sessions）：
    /// 交互会话创建仅登记内存元信息（零磁盘足迹），首次发送转正（meta 落盘）；
    /// 进程重启自然消失（会话从未存在）。登记携带创建时登录用户
    /// （[`PendingEntry`]），列表/详情仅对同登录态可见（用户级数据隔离）。
    pub(super) pending_sessions: std::sync::Mutex<HashMap<String, PendingEntry>>,
    /// A2A 来源徽标表（session_id → 调用方身份 `name(instance_id)`）：A2A 执行器
    /// 驱动某会话本轮前登记、收束后清除；广播漏斗据此给审批请求补
    /// `source_agent_id`（前端审批卡展示「来自实例 X」），仅 A2A 轮生效。
    pub(super) a2a_senders: Arc<std::sync::Mutex<HashMap<String, String>>>,
}

/// 未落盘会话登记条目：元信息 + 创建时登录用户（进程级 `current_user`）。
///
/// `owner` 仅用于可见性过滤（列表/详情只对同登录态的登记可见），转正落盘时
/// 丢弃（`sessions_meta.json` 只存 [`SessionMeta`]）。
pub(super) struct PendingEntry {
    pub(super) meta: SessionMeta,
    /// 登记时的登录用户（`None` = 未登录公共态）。
    pub(super) owner: Option<Arc<str>>,
}

impl SessionRuntime {
    pub(super) fn new() -> Self {
        Self {
            broadcast: Arc::new(std::sync::RwLock::new(HashMap::new())),
            run_host: std::sync::OnceLock::new(),
            browser_broadcast: tokio::sync::RwLock::new(HashMap::new()),
            global_browser_broadcast: broadcast::channel(256).0,
            busy_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            pending_approvals: Arc::new(std::sync::Mutex::new(HashMap::new())),
            session_anchors: Arc::new(std::sync::Mutex::new(HashMap::new())),
            changes: Arc::new(crate::session_run::ChangesStore::new()),
            settle_tap: Arc::new(std::sync::Mutex::new(Vec::new())),
            approval_tap: Arc::new(std::sync::OnceLock::new()),
            pending_sessions: std::sync::Mutex::new(HashMap::new()),
            a2a_senders: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    /// 装配会话 run 宿主（M10c-3，启动期调用一次）：广播适配闭包把
    /// `SessionEvent` 直投到会话通道（M10d 起通道类型
    /// `broadcast::Sender<SessionEvent>`，serde 过渡桥已移除），并在同点
    /// 维护未决审批表（对齐原引擎事件泵的登记/清理逻辑，审批回填路由零改动）。
    pub(super) fn attach_run_host(
        &self,
        memory_pipeline: Arc<crate::memory_pipeline::MemoryPipeline>,
        facade: crate::session_run::resident::FacadeDeps,
    ) {
        let emitter = self.session_broadcast();
        // 忙碌表与外围读点（submit / GET /running）共享同一实例，run 编排与
        // 外围裁决状态同源（M10c-3 忙碌表统一）。
        // trace 锚点解析器：run spawn 时把 run span 挂到会话 trace（锚点随
        // create / 恢复路径登记、delete 移除）。
        let anchors = Arc::clone(&self.session_anchors);
        let host = crate::session_run::SessionRunHost::new(emitter)
            .with_busy(Arc::clone(&self.busy_sessions))
            .with_trace_anchor_resolver(Arc::new(move |session_id: &str| {
                anchors
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(session_id)
                    .cloned()
            }))
            // 记忆两阶段流水线：run 终态触发提取/整合 fork-agent。
            .with_memory_pipeline(memory_pipeline)
            // 本轮改动摘要存储（deliverables 一期）：run 终态记录 + 路由读取。
            .with_changes(Arc::clone(&self.changes))
            // 门面依赖快照：常驻 driver 构造用（`start_run` 空闲分支惰性 spawn）。
            .with_facade_deps(facade);
        let _ = self.run_host.set(Arc::new(host));
    }

    /// 构造会话事件广播桥（[`SessionBroadcast`]）：未决审批表维护 + 会话通道
    /// 直投（M10d 起 `SessionEvent` 即通道契约，serde 过渡桥已移除）。
    /// `attach_run_host` 与 M10c-3 句柄装配（钩子 emitter / goal 旁路广播）
    /// 共用同一适配逻辑。
    pub(super) fn session_broadcast(&self) -> crate::session_run::SessionBroadcast {
        let broadcast = Arc::clone(&self.broadcast);
        let pending = Arc::clone(&self.pending_approvals);
        let settle_tap = Arc::clone(&self.settle_tap);
        let approval_tap = Arc::clone(&self.approval_tap);
        let a2a_senders = Arc::clone(&self.a2a_senders);
        Arc::new(
            move |session_id: &str, event: &crate::session_run::SessionEvent| {
                // A2A 来源标注（阶段 6 收尾）：本轮由 A2A 消息驱动的会话，其审批
                // 请求在漏斗处统一补 `source_agent_id` 徽标（子代理桥已带徽标的
                // 不覆盖），未决表 / 审批代理 / 会话通道三处同源拿到同一标注事件。
                let owned;
                let event = match event {
                    SessionEvent::PermissionRequired { request }
                        if request.source_agent_id.is_none() =>
                    {
                        let mut request = request.clone();
                        request.source_agent_id = a2a_senders
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get(session_id)
                            .cloned();
                        owned = SessionEvent::PermissionRequired { request };
                        &owned
                    }
                    _ => event,
                };
                match event {
                    SessionEvent::PermissionRequired { .. }
                    | SessionEvent::DirectoryRequested { .. }
                    | SessionEvent::QuestionRequested { .. }
                    | SessionEvent::PlanProposed { .. } => {
                        super::SessionService::track_pending_approval(&pending, session_id, event);
                        // butler approval_proxy 审批代理（§5.6）：审批请求信件
                        // 来源；tap 惰性回填，未装配时零开销（tap 自过滤种类）。
                        if let Some(tap) = approval_tap.get() {
                            tap(session_id, event);
                        }
                    }
                    // denied 清表由 sink `on_tool_end` 内部兜底（deny_pending_by_tool_name），
                    // 此处无需重复处理。
                    SessionEvent::RunEnd { .. } => {
                        // 回合收尾清扫：残留待决（取消 / 异常路径未经中断的）一律
                        // 以 cancelled 终态广播后清表——对齐 dsh turn-enclosed 约束
                        // （回合结束不存在未闭合 ask），前端凭 ApprovalResolved 收卡。
                        let drained = pending
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(session_id)
                            .unwrap_or_default();
                        if let Some(tx) = broadcast
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get(session_id)
                        {
                            for stale in &drained {
                                if let Some((kind, key)) =
                                    super::approvals::pending_entry_key(stale)
                                {
                                    let _ = tx.send(SessionEvent::ApprovalResolved {
                                        kind: kind.to_string(),
                                        key,
                                        outcome: "cancelled".to_string(),
                                    });
                                }
                            }
                        }
                        // 全局结算观察者扇出（§5.4 + CUA 预览回合结束倒计时）：
                        // tap 惰性挂接，空集合时零开销。
                        if let Ok(taps) = settle_tap.lock() {
                            for tap in taps.iter() {
                                tap(session_id, event);
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(tx) = broadcast
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(session_id)
                {
                    let _ = tx.send(event.clone());
                }
            },
        )
    }

    /// 挂接全局结算观察者（butler `events::attach` / CUA 预览装配期调用；
    /// 多观察者扇出，可重复挂接）。
    pub(super) fn attach_settle_tap(&self, tap: SettleTap) {
        self.settle_tap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(tap);
    }

    /// 回填全局审批观察者（butler `approval_proxy::attach` 调用，仅首次生效）。
    pub(super) fn attach_approval_tap(&self, tap: ApprovalTap) {
        let _ = self.approval_tap.set(tap);
    }

    /// 登记会话 trace 锚点（create / 恢复路径调用；delete 时移除）。
    pub(super) fn set_session_anchor(&self, id: &str, anchor: SessionTraceAnchor) {
        self.session_anchors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string(), anchor);
    }

    /// 回合统一提交入口（S5/A-5）：忙碌裁决下沉 run 宿主（M10c-3）。
    ///
    /// 外围仅保留请求级预检（压缩中拒绝 / 排队资格判定）；消息交由
    /// [`SessionRunHost::start_run`] 统一裁决：空闲开新回合（`Started`），回合中
    /// 自动路由排队（`Queued`，`InputQueued` 广播由宿主发出）——运行中提交一律
    /// 走 next-turn 通道等待下一轮（交互自动路由 G2，对齐 dsh inbox 分区语义；
    /// 附件随完整消息入队 D4）。模型覆盖 / directive 提示词 / mention / 页面
    /// 上下文随 `RunInput` 下发。
    ///
    /// `force`（设计 §三 Force）：忙碌中取消当前回合、本输入暂存待 run 收尾
    /// 拉起新回合消费（`Forced`）——豁免排队资格判定（附件 / mention /
    /// 页面上下文随新回合法生效）；压缩中仍拒绝。
    ///
    /// `lane` 当前统一 [`SubmitLane::Default`]；S6-6c 分 lane 隔离时在此分流。
    /// `source` 进 `RunInput.source`（turn_start 审计）：常规用户消息 / butler
    /// 派发（[`RunSource::Delegated`]，§5.2.2）。
    /// `partition`：请求身份分区——HTTP 路由经 `Identity` 下传；程序化调用方
    /// 在调用点显式传座位分区（不再回退进程级座位，消除多账号共存下的分区漂移）。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn submit(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        text: String,
        model: Option<String>,
        reasoning_effort: Option<ava_providers::ReasoningEffort>,
        directive: Option<&str>,
        attachments: Vec<AttachmentInput>,
        mentions: Vec<MentionInput>,
        context: Option<String>,
        lane: SubmitLane,
        source: RunSource,
        force: bool,
    ) -> Result<SendOutcome, String> {
        let _ = lane; // lane 贯通（S6c）；并发上限 / 嵌套防护等通用策略按 lane 在此分流。
        // 归档门（对齐 dsh `ArchivedSessionGate`）：归档会话一律拒绝开新回合。
        // 归档语义是「用户主动收起，不该再产生新内容」；拦住后 butler 派发 /
        // 定时任务 / 渠道入站等程序化入口也不会把已归档会话重新写活。
        if svc.is_archived(partition, id) {
            return Err("会话已归档，请先恢复后再继续对话".to_string());
        }
        // 请求级预检：手动压缩中一律拒绝；忙碌中排队资格判定（G2 自动路由）：
        // 排队消息以完整消息本体入队（附件随 content 入队，D4 admit），但
        // mention/页面上下文依赖开 run 时的 meta 注入段，排队消息无 run
        // 可挂，仍拒绝。model 参数不参与判定——前端发送时总会带上
        // selectedModel（非空），若把 model 当作不可插话条件，所有纯文本
        // 排队都会被误判为「切换模型」而拒绝。模型仅作消息标记。
        // force 豁免资格判定：本输入将作为取消后的独立新回合消费。
        {
            let busy = self
                .busy_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(kind) = busy.get(id).copied() {
                if kind == BusyKind::Compacting {
                    return Err("会话正在压缩上下文，请稍后再发送".to_string());
                }
                // 到此 kind 必为 Turn（Compacting 已提前返回）。排队消息无 run
                // 可挂 meta 注入段：mention / 页面上下文仍拒绝（force 豁免——
                // 本输入将作为取消后的独立新回合消费）。
                if !force && (!mentions.is_empty() || context.is_some()) {
                    return Err(
                        "排队消息不支持 mention 路由与页面上下文，请等待回合结束后发送".to_string(),
                    );
                }
            }
        }
        let handle = svc.get_or_load_handle(partition, id).await?;
        // directive：/swarm toggle 会话级 swarm 单元（激活/解除经提醒总线在下一
        // turn 边界注入；run 内已激活的编排指令持续生效至解除）。
        if let Some(cmd) = directive {
            if cmd.trim().eq_ignore_ascii_case("swarm") {
                let enabled = *handle
                    .swarm_mode
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *handle
                    .swarm_mode
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = !enabled;
            }
        }
        // 默认模型读取链（P2-a-2）：请求级 model 缺省时按「会话内选择 →
        // 策略表 conversation → 装配期兜底」解析后显式注入 RunInput，
        // 使请求级 → 会话级 → 策略级的五级链在发送入口一处收口。
        let model = Some(model.unwrap_or_else(|| svc.resolve_default_model(partition, Some(id))));
        // P2-d-3：默认模型链全空（无会话选择 / 策略 / env 兜底）时明确报错，
        // 不再静默落回失效的硬编码模型。
        if model.as_deref().is_none_or(|m| m.trim().is_empty()) {
            return Err(
                "未配置对话模型：请在 设置 → 模型引擎 → 核心模型设定 中选择默认对话模型，\
                 或设置环境变量 AVA_DEFAULT_MODEL"
                    .into(),
            );
        }
        tracing::debug!(session = %id, model = ?model, default_model = %svc.default_model, "send: 进入会话消息发送");

        // mention 注入：路由规则作为独立 internal 用户消息注入（对齐 claude-code isMeta：
        // 模型可见、落盘带标记、前端不渲染），用户原文保持干净。
        let mut meta_contexts: Vec<String> = Vec::new();
        if let Some(injection) = self.collect_mention_injection(svc, &mentions) {
            meta_contexts.push(injection);
        }

        // 页面等额外上下文：作为独立隐藏 user 消息注入轮首（is_meta，前端不渲染）。
        if let Some(ctx) = context.as_deref() {
            if !ctx.trim().is_empty() {
                meta_contexts.push(ctx.to_string());
            }
        }

        // 组装用户输入三分支：纯文本 → 正文；文本+附件 → 混排（实际文本 + 媒体
        // 块同条，飞书/钉钉图文混排）；纯媒体（微信等无文本场景）→ 媒体独立成条，
        // 「上传图片」等说明经 meta_contexts 以独立 user 消息先行注入（is_meta
        // 落盘、前端不渲染）。
        let content = if attachments.is_empty() {
            vec![InputContentBlock::Text { text: text.clone() }]
        } else if text.trim().is_empty() {
            meta_contexts.push(media_note(&attachments));
            build_media_blocks(&attachments)?
        } else {
            match build_user_input(&text, &attachments)? {
                ava_providers::types::UserInput::Text(t) => {
                    vec![InputContentBlock::Text { text: t }]
                }
                ava_providers::types::UserInput::Blocks(blocks) => blocks,
            }
        };
        let input = RunInput {
            content,
            meta_contexts,
            model: model.clone(),
            reasoning_effort,
            agent_prompt: None,
            source,
            force,
            ..Default::default()
        };
        let host = self
            .run_host
            .get()
            .ok_or_else(|| "run host 未装配".to_string())?;
        let outcome = host.start_run(id, input).await?;

        if matches!(outcome, StartOutcome::Started) {
            // lazy creation 转正（对齐 dsh first-append materialization）：未落盘
            // 会话首次发送成功开跑 → pending 元信息移入 sessions_meta.json 落盘。
            // 此前该会话零磁盘足迹，进程崩溃即从未存在。
            svc.materialize_pending_meta(partition, id);
            // 首条消息自动生成标题并持久化（插话入队不刷新——消息尚未落盘）。
            // 仅空标题 / 占位「新会话」参与（`needs_title`）：显式命名的会话
            // （HTTP create 的 title、butler 派发 worker 的摘要标题、用户 rename）
            // 不被自动标题覆盖。
            let need_title = {
                let meta = svc.load_meta(partition);
                meta.get(id)
                    .is_some_and(|m| super::autotitle::needs_title(&m.title))
            };
            if need_title {
                // 标题用剥离命令前缀后的文本（落盘原文保留 /命令 pill 噪音不进标题）。
                let stripped = super::messages::strip_slash_prefix(&text);
                if let Some(t) = title_from(stripped, super::autotitle::TITLE_MAX_CHARS) {
                    let mut meta = svc.load_meta(partition);
                    if let Some(m) = meta.get_mut(id) {
                        m.title = t.clone();
                    }
                    svc.save_meta(partition, &meta);
                    // 异步 LLM 语义标题（fire-and-forget）：失败静默保留兜底；
                    // 提交经 CAS 守卫让位生成期间的 rename 竞态。
                    // 模型来源策略表（P2-b-1）：autotitle → conversation → 兜底。
                    super::autotitle::title_llm::spawn(svc, partition, id, stripped, &t);
                }
            }
            // 更新会话更新时间。
            let mut meta = svc.load_meta(partition);
            if let Some(m) = meta.get_mut(id) {
                m.updated_at = now_str();
            }
            svc.save_meta(partition, &meta);
            // 广播 sessions_changed：发送路径的列表变更（转正 / 标题 / 更新时间）
            // 即时推送前端刷新侧边栏（对齐 tasks/channels/autotitle 广播模式；
            // 渠道服务未装配时跳过，变更仍随下次主动刷新可见）。
            if let Some(events) = svc
                .channel_service
                .get()
                .and_then(Weak::upgrade)
                .map(|channels| channels.event_sender())
            {
                let _ = events.send(serde_json::json!({ "type": "sessions_changed" }));
            }
        }
        // 唤醒预算清零（方案 §6）：用户输入拉起 run（含排队）即恢复预算；
        // 其余来源（Meta/Delegated/Retry）不重置。
        if source == RunSource::User {
            svc.reset_wake_budget(id);
        }
        match outcome {
            StartOutcome::Started => Ok(SendOutcome::Started),
            StartOutcome::Queued { item_id } => Ok(SendOutcome::Queued { item_id }),
            StartOutcome::Forced => Ok(SendOutcome::Forced),
        }
    }

    /// 恢复目标后拉起续跑：目标已转为 active 且引擎空闲时，拉起 goal 续跑轮
    /// （idle 收尾后的独立请求序列，对齐 dsh `startsRequestSeries`），无需用户
    /// 再发消息。
    ///
    /// 守卫链收拢循环侧（[`GoalFollowUp::decide_pull`]，与 run 收尾 pull-up /
    /// 常驻 claim 共用守卫链口径）：goal 存在且 active → 轮次耗尽熔断（持久
    /// `block(round-limit)`）→ 预留 round → `<goal_round>` 提示构造。HTTP
    /// resume 为显式拉起，不读上一 run 终态（`last_status = None`，不触发
    /// 中断 / 错误让行）。
    ///
    /// 以下情况静默跳过（返回 `Ok(false)`，不视为错误）：
    /// - 回合进行中（busy 守卫；run 收尾 pull-up 会按 goal 状态自动续跑）；
    /// - 目标非 active（暂停后查看状态等场景，无续跑必要）；
    /// - 轮次耗尽（持久 block(round-limit) 后停止）；
    /// - 自动续跑开关关闭（butler 常驻会话，T7b）。
    ///
    /// 返回 `Err` 仅表示会话不可用（未知会话 / 无事件通道）。
    pub(super) async fn resume_goal_continuation(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
    ) -> Result<bool, String> {
        // 回合进行中：run 收尾 pull-up 会在 idle 边界继续，重复拉起会导致并发 run。
        if self
            .busy_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
        {
            return Ok(false);
        }
        let handle = svc.get_or_load_handle(partition, id).await?;
        // 续跑判定（循环侧权威口径，共用 decide_pull 守卫链；开关在构造期已
        // 绑定——butler 常驻会话 continuation_allowed=false）。
        let Some(goal) = &handle.goal else {
            return Ok(false);
        };
        let Some(input) =
            super::continuation::goal_round_run_input(&goal.decide_pull(None))
        else {
            return Ok(false);
        };
        tracing::info!(session = %id, "resume_goal_continuation: 恢复后空闲，拉起 goal 续跑轮（独立请求序列）");
        let host = self
            .run_host
            .get()
            .ok_or_else(|| "run host 未装配".to_string())?;
        Ok(matches!(
            host.start_run(id, input).await?,
            StartOutcome::Started
        ))
    }

    /// 把 mention 列表收集为本轮内部上下文注入文本（对齐 Qbot 的 MANDATORY ROUTING RULE）。
    ///
    /// - `@agent_id`：强制主 agent 用 `DelegateToExpert` 委派给被 @ 的专家。
    /// - `#skill`：提示主 agent 优先使用该技能（技能本身已通过 `skill_tools` 注入）。
    /// - `#plugin` / `#plugin:skill`：注入插件路径/文档/组件上下文，引导主 agent 专注使用该插件。
    ///
    /// 返回 `None` 表示无可注入内容（空列表 / 所有 mention 均无规则）。
    fn collect_mention_injection(
        &self,
        svc: &SessionService,
        mentions: &[MentionInput],
    ) -> Option<String> {
        if mentions.is_empty() {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        for m in mentions {
            let p = match m.r#type.as_str() {
                "agent_id" => {
                    let def = svc.expert_store.get(&m.id);
                    mention_injection(def.as_ref(), m)
                }
                "plugin" => self.plugin_mention_injection(svc, m),
                _ => mention_injection(None, m),
            };
            if let Some(p) = p {
                parts.push(p);
            }
        }
        if parts.is_empty() {
            return None;
        }
        Some(parts.join("\n\n"))
    }

    /// 生成插件 mention 的注入文本：读取插件上下文并逐条列出其能力清单。
    fn plugin_mention_injection(&self, svc: &SessionService, m: &MentionInput) -> Option<String> {
        // token 形如 `#Plugin:{pluginId}` 或 `#Plugin:{pluginId:skillName}`；
        // 前端以 `id` 字段携带完整 token 内容，这里解析出 plugin_id 与可选 skill_name。
        let raw = m.id.trim();
        let (plugin_id, skill_name) = parse_plugin_token(raw);
        // 插件未安装 / 已禁用：显式注入不可用提示（对齐 expert mention 的 unavailable
        // 分支），避免模型面对裸 token 臆测插件能力。
        let Some(ctx) = svc.plugins.context_for(plugin_id) else {
            return Some(plugin_mention_unavailable(raw));
        };
        Some(render_plugin_mention(&ctx, plugin_id, skill_name))
    }

    /// 中断当前回合（M10c-3：取消活跃 run 令牌，经 run 宿主）。
    ///
    /// `cancel_run` 保留未注入队列（keepInbox，随下一次 run 继续调度）并清宿主
    /// 未决审批表；路由侧恢复表先逐条广播 `cancelled` 终态（前端立即收卡，
    /// 对齐 dsh abort 即 cancelled 语义）再清空，避免重载后出现幻影审批卡。
    pub(super) async fn interrupt(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
    ) -> Result<(), String> {
        svc.get_or_load_handle(partition, id).await?;
        let host = self
            .run_host
            .get()
            .ok_or_else(|| "run host 未装配".to_string())?;
        host.cancel_run(id);
        svc.resolve_all_pending(id, "cancelled");
        Ok(())
    }

    /// 运行中会话清单（回合进行中 / 手动压缩中）。
    ///
    /// 供 `GET /v1/sessions/running`：前端刷新 / 重连后恢复 isLoading 运行态。
    /// 返回 `(会话 id 列表, id → 占用来源)`：前端据 `compacting` 来源不恢复
    /// isLoading 而展示压缩中态（§9-2 数据自愈，避免压缩终态事件错过窗口卡加载）。
    pub(super) async fn running_sessions(&self) -> (Vec<String>, HashMap<String, &'static str>) {
        // `ResidentIdle`（常驻空闲边界）不导出：run 存活但无进行中回合，权威
        // 运行态只认 turn/compacting——否则前端刷新恢复会把已完成的轮次卡成
        // 永久「思考中」占位。
        let guard = self
            .busy_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = guard
            .iter()
            .filter(|(_, kind)| **kind != BusyKind::ResidentIdle);
        (
            live.clone().map(|(k, _)| k.clone()).collect(),
            live.map(|(k, v)| (k.clone(), v.as_str())).collect(),
        )
    }

    /// 手动压缩当前会话上下文（对齐 claude-code `/compact`）。
    ///
    /// `/compact` 指令以普通 user item 先行落盘（对齐 claude-code 本地命令留痕）：
    /// 作为后续 compacted notice 的血缘锚点，前端历史按 user 锚定切组，手动压缩
    /// 独立成组（重载后与 live 乐观气泡同构）；普通 user item（非 is_meta）保证
    /// 历史投影可见。先落盘再收集视图：compact_now 边界移至末尾，指令本身折叠进
    /// 摘要区，不进后续模型上下文。
    ///
    /// 压缩过程事件（`Compacting` → `CompactionStarted/Finished/Failed` →
    /// `Compacted`）经会话广播通道推送，前端据此渲染压缩态并刷新上下文占比。
    /// 回合进行中 / 正在压缩时拒绝（`busy_sessions` 互斥）。
    pub(super) async fn compact(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
    ) -> Result<(), String> {
        {
            let busy = self
                .busy_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if busy.get(id).copied().is_some_and(BusyKind::blocks_manual_action) {
                return Err("会话正忙，请等待当前回合结束后再压缩".to_string());
            }
        }
        let handle = svc.get_or_load_handle(partition, id).await?;
        let Some(compaction) = &handle.compaction else {
            return Err("当前会话未配置压缩器，无法压缩".to_string());
        };
        self.busy_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string(), BusyKind::Compacting);
        // 活跃血缘链视图（rewind 分叉的被遗弃分支不参与压缩）；压缩事件经装配期
        // 注入的广播 emitter 下发（CompactionStarted/Finished/Failed + Notice）。
        let messages = {
            let mut session = handle
                .transcript
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = session.append_user(&next_uuid(), "/compact");
            items_to_agent_messages(&active_chain(&session.items))
        };
        let compaction = Arc::clone(compaction);
        // keepInbox：压缩折叠历史摘要，未注入队列（steering / follow_up）是尚未
        // 送达的用户消息，不属被折叠上下文——保留并随下一次 run 继续调度
        // （对齐中断路径的保留语义；队列无静默丢弃路径）。
        let busy_flag = Arc::clone(&self.busy_sessions);
        let busy_sid = id.to_string();
        tokio::spawn(async move {
            let _ = compaction.compact_now(&messages).await;
            busy_flag
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&busy_sid);
        });
        Ok(())
    }

    /// 重试会话末轮（对齐 dsh manual continuation）：末轮以可重试错误收尾时，
    /// 不产生新提问、不重放用户输入——把血缘叶子回拨到末条非 meta 用户消息后
    /// 以空输入续跑。模型面因此收窄回该提问，旧错误条目仍 append-only 保留
    /// （只是不在活跃链上，`active_chain` 读侧自动排除）。
    ///
    /// `model` 为本次重试使用的模型（前端传当前选择；None 回退会话默认，随
    /// `RunInput.model` 单次生效）。`reasoning_effort` 同为单次生效的会话级
    /// 思考强度覆盖（对齐 dsh，与 send 链路一致）。会话忙（回合进行中 / 压缩
    /// 中）拒绝；尾部校验与回拨在同一锁内完成，防预检与 rewind 之间的竞态。
    pub(super) async fn retry(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        model: Option<String>,
        reasoning_effort: Option<ava_providers::ReasoningEffort>,
    ) -> Result<(), String> {
        {
            let busy = self
                .busy_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if busy.get(id).copied().is_some_and(BusyKind::blocks_manual_action) {
                return Err("会话正忙，无法重试".to_string());
            }
        }
        let handle = svc.get_or_load_handle(partition, id).await?;
        // 尾部校验 + 回拨锚点（同一锁内完成）。
        let anchor = {
            let session = handle
                .transcript
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !session.tail_is_retriable_error() {
                return Err("末轮不可重试（仅可重试错误回合）".to_string());
            }
            session
                .last_non_meta_user_uuid()
                .ok_or_else(|| "末轮不可重试（未找到用户消息）".to_string())?
        };
        handle
            .transcript
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rewind_leaf(&anchor)
            .map_err(|e| e.to_string())?;
        let input = RunInput {
            content: Vec::new(),
            meta_contexts: Vec::new(),
            model,
            reasoning_effort,
            agent_prompt: None,
            source: RunSource::Retry,
            ..Default::default()
        };
        let host = self
            .run_host
            .get()
            .ok_or_else(|| "run host 未装配".to_string())?;
        host.start_run(id, input).await?;
        Ok(())
    }

    /// 撤回尚未注入的插话（`item_id` 定位，双队列查找）。
    ///
    /// 成功落盘 `input_queued_cancelled` journal + 广播
    /// `InputQueuedCancelled { id }`（多端同步移除气泡）；
    /// 已注入 / id 不存在 → `Ok(false)`（调用方映射 409）。
    pub(super) async fn cancel_steering(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        item_id: &str,
    ) -> Result<bool, String> {
        let handle = svc.get_or_load_handle(partition, id).await?;
        let Some(queue) = &handle.steering else {
            return Ok(false);
        };
        let cancelled = queue.cancel(item_id);
        if cancelled {
            crate::session_run::queue_journal::record_cancelled(&handle.bridge(), item_id);
            let tx = self
                .broadcast
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(id)
                .cloned()
                .ok_or_else(|| "会话无事件通道".to_string())?;
            let _ = tx.send(SessionEvent::InputQueuedCancelled {
                id: item_id.to_string(),
            });
        }
        Ok(cancelled)
    }

    /// 编辑尚未注入的插话内容（`item_id` 定位，保持队列顺序；双队列查找）。
    ///
    /// 成功落盘 `input_queued_updated` journal + 广播
    /// `InputQueuedUpdated { id, text }`（多端同步改文案）；
    /// 已注入 / id 不存在 → `Ok(false)`（调用方映射 409）。
    pub(super) async fn edit_steering(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        item_id: &str,
        text: String,
    ) -> Result<bool, String> {
        let handle = svc.get_or_load_handle(partition, id).await?;
        let Some(queue) = &handle.steering else {
            return Ok(false);
        };
        let message = crate::steering::PendingMessage::text(text.clone());
        let updated = queue.edit(item_id, message.clone());
        if updated {
            crate::session_run::queue_journal::record_updated(&handle.bridge(), item_id, &message);
            let tx = self
                .broadcast
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(id)
                .cloned()
                .ok_or_else(|| "会话无事件通道".to_string())?;
            let _ = tx.send(SessionEvent::InputQueuedUpdated {
                id: item_id.to_string(),
                text,
            });
        }
        Ok(updated)
    }

    /// 提升排队消息为插话（follow_up → steering，仅回合进行中可操作）。
    ///
    /// 成功落盘 `input_queued_promoted` journal + 重发 `InputQueued { id, text }`
    /// （前端按 id 幂等更新通道徽标：排队 → 插话）；
    /// id 不在 follow_up 队列 / 已注入 → `Ok(false)`（调用方映射 409）。
    pub(super) async fn promote_steering(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        item_id: &str,
    ) -> Result<bool, String> {
        let handle = svc.get_or_load_handle(partition, id).await?;
        let Some(queue) = &handle.steering else {
            return Ok(false);
        };
        let Some(message) = queue.promote(item_id) else {
            return Ok(false);
        };
        crate::session_run::queue_journal::record_promoted(&handle.bridge(), item_id);
        let tx = self
            .broadcast
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| "会话无事件通道".to_string())?;
        let _ = tx.send(SessionEvent::InputQueued {
            id: item_id.to_string(),
            text: message.text_of(),
        });
        Ok(true)
    }

    /// 在会话中同步执行一轮并等待完成，返回最终答案。
    ///
    /// 供自动化调度器与「立即执行」复用：创建/复用会话 → 执行 prompt →
    /// 消费事件流至结束 → 返回最终助手文本。与 `submit`（异步非阻塞广播）不同，
    /// 本方法**等待引擎回合完成**以获取执行结果。
    pub(super) async fn run_and_wait(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        text: String,
    ) -> Result<String, String> {
        // 订阅先于启动：broadcast 缓冲保证启动与消费之间的事件不丢。
        let mut rx = self.subscribe(svc, partition, id).await?;
        let input = RunInput {
            content: vec![InputContentBlock::Text { text }],
            meta_contexts: Vec::new(),
            model: None,
            agent_prompt: None,
            source: RunSource::User,
            ..Default::default()
        };
        let host = self
            .run_host
            .get()
            .ok_or_else(|| "run host 未装配".to_string())?;
        // 忙碌竞态：入队为插话时随当前回合一并等待（终态同样以 run_end 收束）。
        let _ = host.start_run(id, input).await?;
        // 唤醒预算清零（方案 §6）：User 来源 run 拉起即恢复预算。
        svc.reset_wake_budget(id);
        let mut final_answer = String::new();
        while let Ok(event) = rx.recv().await {
            match event {
                SessionEvent::AssistantMessage { text, .. } => final_answer = text,
                SessionEvent::RunEnd {
                    outcome, errors, ..
                } => {
                    if outcome == "model_error" {
                        return Err(errors
                            .iter()
                            .flatten()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("\n"));
                    }
                    break;
                }
                _ => {}
            }
        }
        Ok(final_answer)
    }

    /// 订阅某会话的事件广播（供 WS 推送）。
    pub(super) async fn subscribe(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
    ) -> Result<broadcast::Receiver<SessionEvent>, String> {
        // 确保会话句柄已装配（含恢复），否则广播通道不存在。
        svc.get_or_load_handle(partition, id).await?;
        let map = self
            .broadcast
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx: Option<&broadcast::Sender<SessionEvent>> = map.get(id);
        tx.map(tokio::sync::broadcast::Sender::subscribe)
            .ok_or_else(|| format!("未知会话: {id}"))
    }

    /// 订阅某会话的浏览器命令广播（供 WS 推送 `browser_cmd_request`）。
    pub(super) async fn subscribe_browser(
        &self,
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
    ) -> Result<broadcast::Receiver<crate::browser_cmd::BrowserDispatch>, String> {
        svc.get_or_load_handle(partition, id).await?;
        let map = self.browser_broadcast.read().await;
        let tx: Option<&broadcast::Sender<crate::browser_cmd::BrowserDispatch>> = map.get(id);
        tx.map(tokio::sync::broadcast::Sender::subscribe)
            .ok_or_else(|| format!("未知会话: {id}"))
    }

    /// 向某会话广播浏览器命令下发帧；返回是否成功投递（会话存在且至少一个订阅者）。
    pub(super) async fn dispatch_browser(
        &self,
        id: &str,
        dispatch: crate::browser_cmd::BrowserDispatch,
    ) -> bool {
        let map = self.browser_broadcast.read().await;
        match map.get(id) {
            Some(tx) => tx.send(dispatch).is_ok(),
            None => false,
        }
    }

    /// 向所有会话广播 goal 状态变更事件（`kind: "goal_updated"`），
    /// 供前端 `goalStore` 实时刷新（goal 按工作区隔离，广播到全部会话最简）。
    pub(super) async fn broadcast_goal(&self, goal_json: String) {
        let map = self
            .broadcast
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for tx in map.values() {
            let _ = tx.send(SessionEvent::Notice {
                uuid: ava_harness::transcript::next_uuid(),
                kind: "goal_updated".into(),
                text: goal_json.clone(),
                usage: None,
            });
        }
    }

    /// 向所有活跃会话广播浏览器命令下发帧。
    ///
    /// 内置浏览器命令由 Agent 工具发起，工具不感知会话 id，故广播到所有会话；
    /// 同时**始终**广播到全局通道（`/ws/events` 常驻连接消费）。会话订阅者可能是
    /// 会忽略命令的普通浏览器页面（非 Tauri 环境），仅靠会话通道投递成功就跳过
    /// 全局通道会导致桌面端收不到命令而超时；两端都发，由前端按 `request_id`
    /// 去重（见 `browserCommandHandler`），保证桌面端只要在运行即可接收。
    /// 返回是否成功投递。
    pub(super) async fn dispatch_browser_all(
        &self,
        dispatch: crate::browser_cmd::BrowserDispatch,
    ) -> bool {
        let map = self.browser_broadcast.read().await;
        let mut delivered = false;
        for tx in map.values() {
            if tx.send(dispatch.clone()).is_ok() {
                delivered = true;
            }
        }
        drop(map);
        // 全局通道始终兜底广播（无订阅者时 send 返回 Err，不影响 delivered）。
        if self.global_browser_broadcast.send(dispatch).is_ok() {
            delivered = true;
        }
        delivered
    }

    /// 订阅全局浏览器命令广播（供 `/ws/events` 常驻 WS 推送 `browser_cmd_request`）。
    pub(super) fn subscribe_global_browser(
        &self,
    ) -> broadcast::Receiver<crate::browser_cmd::BrowserDispatch> {
        self.global_browser_broadcast.subscribe()
    }
}

use super::SessionService;

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
