//! 会话服务：创建/列出/删除/重命名/读取会话，驱动 agent 回合并广播会话事件。
//!
//! 每个会话对应一个 harness 句柄（`session_run::SessionRunHandle`，共享
//! provider/registry/权限/审批，独立 transcriber 与 JSONL 落盘）。会话元信息
//! （标题、工作空间、更新时间）持久化到 `data_dir/sessions_meta.json`；会话事件
//! （`SessionEvent`）经 `tokio::sync::broadcast` 按 session_id 广播，供
//! `/ws/session/{id}` 订阅推送。

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, PoisonError, Weak};
use tokio::sync::broadcast;

use ava_creative::CreativeManager;
use ava_harness::agents::{SubAgentHost, TaskRegistry};
use ava_harness::tools::ports::{DirectoryRequester, PlanApprover, QuestionAsker, SessionObserver};
use ava_harness::tools::Approver;
use ava_harness::transcript::projection::{ProjectionSnapshot, SessionHeader, SessionProjection};
use ava_harness::transcript::SessionStore;
use ava_harness::transcript::UserPartition;
use ava_providers::Provider;
use ava_toolkit::background::BackgroundManager;
use ava_toolkit::ExpertAgentStore;

use crate::browser_cmd::BrowserDispatch;
use crate::group_chat::GroupChatService;
use crate::mcp::McpManager;
use crate::providers::ProviderRouter;
use crate::session_projection::{ContextUsageProjection, SessionProjectionDriver};
use crate::session_run::{RunSource, SessionEvent};
use crate::utils::{file_mtime_str, find_session_path, now_str};

mod types;

/// 工作空间集中隔离区目录名（`<AVA_HOME>/<WORKSPACES_DIR>/<name>`）。
pub const WORKSPACES_DIR: &str = "workspaces";

/// 缺省工作空间目录名（未显式指定工作空间时的统一落点）。
pub const DEFAULT_WORKSPACE_NAME: &str = "default_workspace";

/// 分区内的缺省工作空间路径：`<partition>/workspaces/default_workspace`。
///
/// 全平台统一缺省：`AVA_WORKSPACE_ROOT` 未设置时，普通会话与 butler 派发均落到
/// 此目录（幂等创建由调用方负责），避免使用服务进程启动目录（可能是 exe 资源
/// 目录或开发 cwd，不适合承载任务产物）。
pub fn default_workspace_for(partition: &UserPartition) -> PathBuf {
    partition.workspaces().join(DEFAULT_WORKSPACE_NAME)
}

/// 过渡包装（P6 删）：公共根形态，供启动期与 butler 装配使用；会话创建走
/// [`default_workspace_for`]。
pub fn default_workspace_in(data_dir: &Path) -> PathBuf {
    default_workspace_for(&UserPartition::public(data_dir))
}

pub use self::types::*;

pub(crate) mod messages;

use messages::{item_to_message, project_message_window};

mod prompt;

mod registry;

mod approvals;

mod turn_host;

pub mod autotitle;

pub(crate) mod continuation;

mod mode;
mod mode_sync;
mod rules;

// 会话权限判定层供 bridges::approval 审批桥复用（M7 审批流，M10 装配切换）。
pub use mode::{
    plan_mode_text, ApprovalTier, Capability, SessionModeState, SessionPermissionEngine,
    TierExecModeSource, WorkflowState,
};
pub use rules::{Pattern, PermissionRuleStore, Rule, RuleBehavior, SessionRuleSet};

pub(crate) mod multi_agent;

mod runtime;

use self::runtime::{ApprovalTap, PendingEntry, SessionRuntime, SettleTap, SubmitLane};

mod sidechain_gc;

mod spill_gc;

mod archive_store;

mod trash_gc;

use self::archive_store::ArchiveStore;

pub(crate) mod background_notify;

// pub(crate)：session_run e2e 边界测试直接驱动 restore_window_seed（窗口契约
// 「模型切换 → 登记变更 → 反扫恢复」专项，B1 roadmap）。
pub(crate) mod handle_assembly;

/// 团队成员的无人值守提问应答器：任何交互提问都得到固定降级提示。
///
/// 团队为程序化调度的无人值守运行，用户不会回答成员的提问；用固定提示替代
/// 全局 WS 提问通道，避免成员回合在 `AskUserQuestion` 处死等（交互工具降级）。
struct TeamUnattendedAsker;

#[async_trait::async_trait]
impl QuestionAsker for TeamUnattendedAsker {
    async fn ask(&self, _message: &str, _schema: &Value, _tool_call_id: &str) -> String {
        "（团队运行中无人值守，用户不会回答该提问。请基于任务看板与共享工作空间自主决策并继续推进。）"
            .to_string()
    }
}

/// 系统通知条目的 journal 持久化策略（方案 §7）。steering 通道默认 volatile
/// （通知类条目重启不恢复）；worker 结论通知的 busy 排队路径需 Journaled，
/// 使无人在场时错过的结论随重启 queued journal 重建恢复（对齐 follow_up
/// 排队语义；idle 唤醒路径直接以 run 输入落盘，无需 journal）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeJournal {
    /// 不落 journal（重启后不恢复，既有语义）。
    Volatile,
    /// 条目带 journaled 标记并落 queued journal（`QueueChannel::Steering`）。
    Journaled,
}

/// 会话服务。
pub struct SessionService {
    data_dir: PathBuf,
    /// 当前座位槽（P4 下传 Identity 的过渡承载：运行期分区解析按座位，
    /// 未绑定座位回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
    router: Arc<std::sync::Mutex<ProviderRouter>>,
    /// 与工作空间无关的共享工具（browser / memory / skills 等），跨会话复用
    /// （Arc 共享，G8 形态）。注意：creative 工具不在此列表中，它们在
    /// build_registry 中按会话 workspace_path 重新构建，确保生成结果落到
    /// 各自工作空间下。
    extra_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
    /// 创作管理器（若为 Some，会话构建时会按 workspace 重建 creative 工具）。
    creative_manager: Option<Arc<CreativeManager>>,
    approver: Arc<dyn Approver>,
    question_asker: Arc<dyn QuestionAsker>,
    directory_requester: Arc<dyn DirectoryRequester>,
    plan_approver: Arc<dyn PlanApprover>,
    default_model: String,
    default_workspace_root: PathBuf,
    /// 子 Agent / 后台 worker 任务注册表（跨会话共享）。
    task_registry: Arc<TaskRegistry>,
    /// 广场专家存储端口（由 ava-server `AgentManager` 实现，供广场专家工具注入）。
    expert_store: Arc<dyn ExpertAgentStore>,
    /// MCP 连接池 + 配置读取（会话构建时动态装配 MCP 工具，配置变更无需重启边车）。
    mcp: Arc<McpManager>,
    /// 插件管理（mention 注入插件上下文时读取插件路径/文档/组件信息）。
    plugins: Arc<crate::plugins::PluginManager>,
    /// 技能目录提供者：实时返回过滤后的目录文本（`None` = 未装配或无可用技能），
    /// 供系统提示词分节注入（渐进式披露，对齐 claude-code skill_listing）。
    skill_catalog: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// 技能 frontmatter hooks 提供者：实时聚合已启用技能的 `hooks:` 块
    /// （由装配点用 `SkillsManager::hooks_config` 注入，禁用即不生效）。
    skill_hooks: Option<Arc<dyn Fn() -> ava_harness::hooks::HooksConfig + Send + Sync>>,
    /// 运行时持有者（队列/busy/审批表/广播通道/活跃会话注册表 + 回合生命周期，
    /// 见 runtime.rs；对齐 openclaw「runtime 持有生命周期、gateway 只做路由」）。
    runtime: SessionRuntime,
    /// 会话权限模式注册表（`session_id → 状态`，plan 门禁与主引擎决策层共用）。
    session_modes: Arc<crate::sessions::mode::SessionModeRegistry>,
    /// skill-learning 运行时装配（`None` = 关闭，会话不注入观察者）。
    skill_learning: Option<crate::skill_learning::SkillLearningSettings>,
    /// skill search 主动发现装配（P2；`None` = 关闭，会话不注入发现文本）。
    skill_search: Option<crate::skill_search::SkillSearchSettings>,
    /// 后台唤醒预算计数（方案 §6）：连续由完成通知拉起的 meta run 次数
    /// （投递层 `DeliverOutcome::Woke` 时 +1）；用户输入拉起 run（`RunSource::User`）
    /// 或句柄清理时清零；预算启用且达上限后 settle 改走插话合并。
    consecutive_wake_runs: std::sync::Mutex<HashMap<String, u32>>,
    /// 后台唤醒预算上限（方案 §6）：`None`（缺省）= 不封顶，每条空闲 settle 都
    /// 唤醒开轮（对齐 dsh `maxConsecutiveWakes` unset 默认——「Absent by default:
    /// every idle completion wakes its owner」）；`Some(n)` = 显式 opt-in 防自激链
    /// 预算（唤醒轮又启动任务、其完成再唤醒），超限通知改走插话合并、静默等待
    /// 下次用户输入（dsh 明文的代价）。
    max_consecutive_wakes: Option<u32>,
    /// 共享工作区信任存储（会话钩子 trust 门控：未受信任工作区不触发任何钩子）。
    trust: Arc<std::sync::Mutex<crate::trust::WorkspaceTrustStore>>,
    /// 电脑操作审批目标识别器（ADR-018）：与 `ui_toolset` 共享同一 `UiState`，
    /// 由 `build_run_handle` 注入会话审批桥。`None` = 未装配（测试 / 非桌面平台）。
    cua_targets: Option<ava_computer::CuaApprovalTargets>,
    /// 记忆索引注入（M2）：装配期把 `MEMORY.md` 索引注入系统提示词（零轮次
    /// 被动召回）；`None` = 关闭（`AVA_MEMORY_INJECTION=off` 或未装配）。
    memory_injection: Option<crate::assembly::MemoryInjection>,
    /// 记忆服务（M3 per-workspace）：`build_run_handle` 按会话 workspace 解析
    /// 记忆库并注入 `SaveMemory`/`RecallMemory` 工具；`None` = 未装配（测试）。
    memory: Option<crate::memory::MemoryService>,
    /// 通用客户端设置（`app-settings.json`）：AI 审核等会话装配期配置读取；
    /// `None` = 未装配（测试，审核缺省关闭）。
    app_settings: Option<Arc<crate::app_settings::AppSettings>>,
    /// 模型记录存储（P2-a：默认模型读取链的策略表来源）；
    /// `None` = 未装配（测试，策略级跳过，直接回退 `default_model`）。
    model_store: Option<Arc<crate::providers::ModelStore>>,
    /// 本地认证服务（个人中心同源；butler 提示词用户身份锚点来源）；
    /// `None` = 未装配（测试，回退 OS 账号）。
    auth: Option<Arc<crate::auth::AuthService>>,
    /// 群聊服务弱引用（attach 时回填；恢复群会话注册表时重建群工具用。
    /// Weak 避免与 GroupChatService.sessions 的 Arc<SessionService> 成环）。
    group_chat: OnceLock<Weak<GroupChatService>>,
    /// 渠道服务弱引用（attach 时回填；渠道会话重启水合后按会话 id 反查绑定、
    /// 重建会话级 ChannelInfo 工具。Weak 避免与 ChannelService.sessions 成环，
    /// 同 group_chat）。
    channel_service: OnceLock<Weak<crate::channels::ChannelService>>,
    /// 工作流服务弱引用（attach 时回填；会话注册表经它构造 WorkflowRun 工具。
    /// Weak 避免与 WorkflowService.sessions 的 Arc<SessionService> 成环，同 group_chat）。
    workflow: OnceLock<Weak<crate::workflow::WorkflowService>>,
    /// 编排服务弱引用（attach 时回填；会话注册表经它构造 OrchestrationRun 工具。
    /// Weak 避免与 OrchestrationService.sessions 的 Arc<SessionService> 成环）。
    orchestration: OnceLock<Weak<crate::orchestration::OrchestrationService>>,
    /// ComfyUI 连接服务弱引用（attach 时回填；主装配经它注册 comfy 双工具，
    /// 启用状态由 ComfyService 运行时判定，同 workflow/orchestration 模式）。
    comfy: OnceLock<Weak<crate::comfy_service::ComfyService>>,
    /// TTS 服务弱引用（attach 时回填；主装配经它注册 speak 工具，同 comfy 模式）。
    tts: OnceLock<Weak<crate::tts_service::TtsService>>,
    /// 自弱引用（`attach_weak_self` 装配期回填；标题 LLM 生成等后台任务经它
    /// 回读会话服务做 meta 写回，Weak 避免自持 Arc 泄漏）。
    weak_self: OnceLock<Weak<SessionService>>,
    /// butler 工具集运行时依赖（main 装配期回填；`None` = 但ler 会话无派发
    /// 工具面，测试场景默认无）。
    butler_deps: OnceLock<crate::butler::tools::ButlerDeps>,
    /// 定时任务管理器（main 装配期回填）：公共任务工具面 `crate::task_tools`
    /// 全会话注入的数据源；`None` = 会话无定时任务工具，测试场景默认无。
    tasks: OnceLock<Arc<crate::tasks::TaskManager>>,
}

impl SessionService {
    /// 新建会话服务。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        data_dir: PathBuf,
        seat: Arc<crate::seat::SeatSlot>,
        startup_partition: &UserPartition,
        default_workspace_root: PathBuf,
        router: Arc<std::sync::Mutex<ProviderRouter>>,
        extra_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
        creative_manager: Option<Arc<CreativeManager>>,
        approver: Arc<dyn Approver>,
        question_asker: Arc<dyn QuestionAsker>,
        directory_requester: Arc<dyn DirectoryRequester>,
        plan_approver: Arc<dyn PlanApprover>,
        default_model: String,
        expert_store: Arc<dyn ExpertAgentStore>,
        mcp: Arc<McpManager>,
        plugins: Arc<crate::plugins::PluginManager>,
        skill_catalog: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
        skill_learning: Option<crate::skill_learning::SkillLearningSettings>,
        trust: Arc<std::sync::Mutex<crate::trust::WorkspaceTrustStore>>,
    ) -> Self {
        // sidechain GC（P1-4）：启动时惰性清理全局 sidechain 超限（保留最近 200 个）。
        // 启动期分区由装配方按恢复的登录态显式传入（不读进程级当前用户）。
        sidechain_gc::gc_sidechains(startup_partition);
        // spill owner GC（M5e）：sidechain spill 目录无主会话级联点，启动时
        // 惰性清理（保留最近 200 个 owner 目录，与 sidechain GC 同构）。
        spill_gc::gc_spill_owners(&data_dir);
        // 回收站 GC：清理超过保留期的已删除 transcript（默认 30 天）。
        trash_gc::gc_trash(&data_dir);
        Self {
            data_dir,
            seat,
            default_workspace_root,
            router,
            extra_tools,
            creative_manager,
            approver,
            question_asker,
            directory_requester,
            plan_approver,
            default_model,
            task_registry: Arc::new(TaskRegistry::new()),
            expert_store,
            mcp,
            plugins,
            skill_catalog,
            skill_hooks: None,
            runtime: SessionRuntime::new(),
            session_modes: Arc::new(crate::sessions::mode::SessionModeRegistry::default()),
            skill_learning,
            skill_search: None,
            consecutive_wake_runs: std::sync::Mutex::new(HashMap::new()),
            max_consecutive_wakes: None,
            trust,
            cua_targets: None,
            memory_injection: None,
            memory: None,
            app_settings: None,
            model_store: None,
            auth: None,
            group_chat: OnceLock::new(),
            channel_service: OnceLock::new(),
            workflow: OnceLock::new(),
            orchestration: OnceLock::new(),
            comfy: OnceLock::new(),
            tts: OnceLock::new(),
            weak_self: OnceLock::new(),
            butler_deps: OnceLock::new(),
            tasks: OnceLock::new(),
        }
    }

    /// 装配期注入后台唤醒预算上限（方案 §6；opt-in 防自激链预算，service 级
    /// 配置，非逐会话可变）。缺省（不调用）= 不封顶：每条空闲 settle 都唤醒开轮，
    /// 对齐 dsh `maxConsecutiveWakes` unset 默认。
    pub fn with_wake_budget(mut self, max: u32) -> Self {
        self.max_consecutive_wakes = Some(max);
        self
    }

    /// 装配期注入电脑操作审批目标识别器（ADR-018）：`ui_toolset` 产出的识别器
    /// 由构建方回填，会话审批桥据此对只读动作免批、对应用身份留痕。
    pub fn with_cua_targets(
        mut self,
        targets: ava_computer::CuaApprovalTargets,
    ) -> Self {
        self.cua_targets = Some(targets);
        self
    }

    /// 回填 butler 工具集运行时依赖（main 装配期调用，仅首次生效）。
    pub fn attach_butler_deps(&self, deps: crate::butler::tools::ButlerDeps) {
        let _ = self.butler_deps.set(deps);
    }

    /// 回填定时任务管理器（main 装配期调用，仅首次生效）：公共任务工具面
    /// `crate::task_tools` 全会话注入的数据源。
    pub fn attach_tasks(&self, tasks: Arc<crate::tasks::TaskManager>) {
        let _ = self.tasks.set(tasks);
    }

    /// 定时任务管理器（未回填返回 `None`，测试场景默认无）。
    pub(crate) fn task_manager(&self) -> Option<Arc<crate::tasks::TaskManager>> {
        self.tasks.get().cloned()
    }

    /// 挂接全局结算观察者（butler SessionEventSource 回灌，§5.4；CUA 预览
    /// 回合结束倒计时同挂此扇出，可重复挂接）。
    /// 广播适配闭包在 `RunEnd` 事件处回调各 tap（同步上下文，tap 内自行 spawn）。
    pub(crate) fn attach_settle_tap(&self, tap: SettleTap) {
        self.runtime.attach_settle_tap(tap);
    }

    /// 挂接全局 `RunEnd` 观察者（对外装配接口：bin 装配期调用，如 CUA 预览的
    /// 回合结束倒计时，ADR-008 D6）。多次挂接按序扇出。
    pub fn attach_run_end_observer(&self, tap: SettleTap) {
        self.attach_settle_tap(tap);
    }

    /// 回填全局审批观察者（butler approval_proxy 审批代理，§5.6；仅首次生效）。
    /// 广播适配闭包在 `PermissionRequired` 事件处回调 tap（同步上下文，tap
    /// 内自行 spawn 组装信件投递 butler）。
    pub(crate) fn attach_approval_tap(&self, tap: ApprovalTap) {
        self.runtime.attach_approval_tap(tap);
    }

    /// butler 工具集运行时依赖（`None` = 未装配，但ler 会话不注入派发工具）。
    pub fn butler_deps(&self) -> Option<&crate::butler::tools::ButlerDeps> {
        self.butler_deps.get()
    }

    /// 默认工作空间根（普通会话与 butler 心跳 dream 扫描的基准工作空间）。
    pub fn default_workspace_root(&self) -> &Path {
        &self.default_workspace_root
    }

    /// 回填群聊服务弱引用（GroupChatService::attach_sessions 时调用，仅首次生效）。
    pub(crate) fn set_group_chat(&self, group_chat: Weak<GroupChatService>) {
        let _ = self.group_chat.set(group_chat);
    }

    /// 装配自弱引用（main 装配期调用一次）：标题 LLM 生成等后台任务经它回读
    /// 会话服务（meta CAS 写回），对齐后台通知接线（`background_notify`）的弱引用先例。
    pub fn attach_weak_self(self: &Arc<Self>) {
        let _ = self.weak_self.set(Arc::downgrade(self));
    }

    /// 自弱引用快照（`None` = 未装配，后台任务直接跳过）。
    pub(super) fn weak_self(&self) -> Option<Weak<SessionService>> {
        self.weak_self.get().cloned()
    }

    /// 回填渠道服务弱引用（main 装配期调用，仅首次生效）。
    pub fn set_channel_service(&self, channel_service: Weak<crate::channels::ChannelService>) {
        let _ = self.channel_service.set(channel_service);
    }

    /// 回填工作流服务弱引用（main 装配 WorkflowService 后调用，仅首次生效）。
    pub fn attach_workflow(&self, workflow: Arc<crate::workflow::WorkflowService>) {
        let _ = self.workflow.set(Arc::downgrade(&workflow));
    }

    /// 回填编排服务弱引用（main 装配 OrchestrationService 后调用，仅首次生效）。
    pub fn attach_orchestration(
        &self,
        orchestration: Arc<crate::orchestration::OrchestrationService>,
    ) {
        let _ = self.orchestration.set(Arc::downgrade(&orchestration));
    }

    /// 回填 ComfyUI 连接服务弱引用（main 装配 ComfyService 后调用，仅首次生效）。
    pub fn attach_comfy(&self, comfy: Arc<crate::comfy_service::ComfyService>) {
        let _ = self.comfy.set(Arc::downgrade(&comfy));
    }

    /// 回填 TTS 服务弱引用（main 装配 TtsService 后调用，仅首次生效）。
    pub fn attach_tts(&self, tts: Arc<crate::tts_service::TtsService>) {
        let _ = self.tts.set(Arc::downgrade(&tts));
    }

    /// 装配会话 run 宿主（M10c-3，启动期一次）：转发 runtime
    /// `attach_run_host`（广播适配闭包：SessionEvent 直投 + 未决审批表维护）。
    pub fn attach_run_host(&self, memory_pipeline: Arc<crate::memory_pipeline::MemoryPipeline>) {
        // 门面依赖标记（单层循环下装配全部经宿主 `assemble_run` 完成）：维持
        // `with_facade_deps` 接线与常驻启用开关语义。
        let facade = crate::session_run::resident::FacadeDeps;
        self.runtime.attach_run_host(memory_pipeline, facade);
    }

    /// run 宿主句柄访问器（M10d-2：团队成员回合经 run_host 路径驱动）。
    pub(crate) fn run_host(&self) -> Result<Arc<crate::session_run::SessionRunHost>, String> {
        self.runtime
            .run_host
            .get()
            .cloned()
            .ok_or_else(|| "run host 未装配".to_string())
    }

    /// 本轮改动摘要存储访问器（deliverables 一期；内部与测试用）。
    pub fn changes_store(&self) -> Arc<crate::session_run::ChangesStore> {
        Arc::clone(&self.runtime.changes)
    }

    /// 会话改动 sidecar 路径（经 meta.workspace_path 解析项目目录；会话未知
    /// / 尚未持久化 meta 时返回 `None`）。
    fn changes_sidecar_path(&self, partition: &UserPartition, session_id: &str) -> Option<PathBuf> {
        let ws = self
            .load_meta(partition)
            .get(session_id)?
            .workspace_path
            .clone();
        Some(crate::session_run::changes::persist::sidecar_path(
            std::path::Path::new(&ws),
            session_id,
        ))
    }

    /// 一轮改动摘要（HTTP 读取入口：先懒加载回灌 sidecar 历史——server 重启
    /// 后历史轮次不 404，再查内存存储）。
    pub fn changes_summary(
        &self,
        partition: &UserPartition,
        session_id: &str,
        seq: u64,
    ) -> Option<crate::session_run::changes::store::WorkspaceChangesSummary> {
        let store = self.changes_store();
        store.ensure_loaded(session_id, self.changes_sidecar_path(partition, session_id).as_deref());
        store.summary(session_id, seq)
    }

    /// 摘要中第 `index` 个文件的逐文件 diff（同上，先回灌再查）。
    pub fn changes_file_diff(
        &self,
        partition: &UserPartition,
        session_id: &str,
        seq: u64,
        index: usize,
    ) -> Option<crate::session_run::changes::snapshot::WorkspaceFileDiff> {
        let store = self.changes_store();
        store.ensure_loaded(session_id, self.changes_sidecar_path(partition, session_id).as_deref());
        store.file_diff(session_id, seq, index)
    }

    /// 会话全部轮次改动摘要（队首最旧；回灌端点数据源——`workspace_changes`
    /// 仅广播不落 transcript，前端重启后凭此登记历史轮次卡片坐标）。
    pub fn changes_summaries(
        &self,
        partition: &UserPartition,
        session_id: &str,
    ) -> Vec<crate::session_run::changes::store::WorkspaceChangesSummary> {
        let store = self.changes_store();
        store.ensure_loaded(session_id, self.changes_sidecar_path(partition, session_id).as_deref());
        store.summaries(session_id)
    }

    /// 获取（或懒恢复）会话 run 句柄（M10c-3 句柄路径统一入口）。
    ///
    /// `partition`：请求身份分区（HTTP 路由经 Identity 下传；程序化调用方在
    /// 调用点显式传座位分区）。
    pub(crate) async fn get_or_load_handle(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<Arc<crate::session_run::SessionRunHandle>, String> {
        handle_assembly::get_or_load_handle(self, partition, id).await
    }

    /// 装配层依赖快照（`crate::assembly::assemble` 显式参数传入，不持
    /// `SessionService` 引用；对齐 runtime.rs 先例，避免 Arc 成环）。
    ///
    /// `default_model` 经读取链解析（P2-a-2）：`session_id` 提供时含会话内
    /// 选择级；无会话上下文的调用方传 `None`。
    pub(crate) fn assembly_deps(
        &self,
        partition: &ava_harness::transcript::UserPartition,
        session_id: Option<&str>,
    ) -> crate::assembly::AssemblyDeps {
        crate::assembly::AssemblyDeps {
            data_dir: self.data_dir.clone(),
            partition: Arc::new(partition.clone()),
            router: Arc::clone(&self.router),
            default_model: self.resolve_default_model(partition, session_id),
            mcp: Arc::clone(&self.mcp),
            plugins: Arc::clone(&self.plugins),
            extra_tools: self.extra_tools.clone(),
            creative: self.creative_manager.clone(),
            workflow: self.workflow.get().and_then(Weak::upgrade),
            orchestration: self.orchestration.get().and_then(Weak::upgrade),
            comfy: self.comfy.get().and_then(Weak::upgrade),
            tts: self.tts.get().and_then(Weak::upgrade),
            subagent_limits: crate::subagent::SubAgentLimits::from_env(),
            // 后台完成通知投递端口（双通道）：以自弱引用捕获服务，worker 完成
            // 回调经统一投递层投递（upgrade 失败静默跳过）。
            completion_delivery: self.weak_self().map(background_notify::completion_delivery),
        }
    }

    /// 装配后台任务完成通知（对齐 claude-code `<task-notification>`）。
    ///
    /// 需在 `SessionService` 以 `Arc` 形式存在后调用（main 装配阶段，同
    /// `attach_workflow`）。直连订阅 jobs registry 的 settled 广播，按 owner
    /// 注入发起会话的 steering 队列（见 [`background_notify`]）；同时注入
    /// settle 转存根目录（`<分区>/jobs/<session_id>/<job_id>.log`，
    /// 供 Agent 越界复查，会话删除连带清理；分区由装配方按启动登录态显式
    /// 传入，登录/切号后由身份切换回调重设）。
    pub fn attach_background_notify(self: &Arc<Self>, partition: &UserPartition) {
        BackgroundManager::shared().set_spill_root(partition.jobs());
        background_notify::attach(self);
    }

    /// 注入技能 frontmatter hooks 提供者（会话 hooks 运行时来源之一）。
    pub fn with_skill_hooks(
        mut self,
        skill_hooks: Arc<dyn Fn() -> ava_harness::hooks::HooksConfig + Send + Sync>,
    ) -> Self {
        self.skill_hooks = Some(skill_hooks);
        self
    }

    /// 注入 skill search 主动发现装配（P2 / D-H；默认开，env + app_settings 门控）。
    pub fn with_skill_search(
        mut self,
        skill_search: crate::skill_search::SkillSearchSettings,
    ) -> Self {
        self.skill_search = Some(skill_search);
        self
    }

    /// 注入记忆索引装配依赖（M2；`None` = 关闭注入）。
    pub fn with_memory_injection(
        mut self,
        memory: Option<crate::assembly::MemoryInjection>,
    ) -> Self {
        self.memory_injection = memory;
        self
    }

    /// 注入记忆服务（M3 per-workspace：会话工具按 workspace 解析记忆库）。
    pub fn with_memory(mut self, memory: crate::memory::MemoryService) -> Self {
        self.memory = Some(memory);
        self
    }

    /// 注入通用客户端设置（AI 审核等会话装配期配置读取；未注入时审核关闭）。
    pub fn with_app_settings(mut self, app_settings: crate::app_settings::AppSettings) -> Self {
        // workspace-changes 限额运行配置化（P3.2）：装配期一次性注入。
        self.runtime
            .changes
            .set_limits(app_settings.changes_limits());
        self.app_settings = Some(Arc::new(app_settings));
        self
    }

    /// 注入模型记录存储（P2-a：默认模型读取链的策略表来源；未注入时策略级跳过）。
    pub fn with_model_store(mut self, store: Arc<crate::providers::ModelStore>) -> Self {
        self.model_store = Some(store);
        self
    }

    /// 本地认证服务（个人中心同源）：butler 会话装配期读取活跃用户昵称注入
    /// 提示词身份锚点。`None` = 未装配（测试），prompt 侧回退 OS 账号。
    pub fn with_auth(mut self, auth: Arc<crate::auth::AuthService>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// 默认模型读取链（P2-a-2）：会话内选择（P1-h）→ 策略表 `conversation`
    /// → 本分区首个启用的对话模型 → 装配期兜底 `default_model`
    /// （env `AVA_DEFAULT_MODEL` / 硬编码，最后防线）。
    ///
    /// 请求级 `model` 不在此链——由调用方在 `RunInput.model` 显式传入时直接生效
    /// （`assembly::provider::resolve` 的第一优先级）。`session_id` 为 `None` 时
    /// 跳过会话内选择级（组队 / 工作流子代理等无会话上下文的调用方）。
    pub fn resolve_default_model(
        &self,
        partition: &UserPartition,
        session_id: Option<&str>,
    ) -> String {
        // 级别 2：会话内选择（已落盘 meta 或 lazy creation 进程内登记）。
        if let Some(sid) = session_id {
            let from_meta = self
                .load_meta(partition)
                .get(sid)
                .and_then(|m| m.model_selection.clone());
            let selection = from_meta.or_else(|| {
                self.runtime
                    .pending_sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(sid)
                    .and_then(|p| p.meta.model_selection.clone())
            });
            if let Some(sel) = selection.filter(|s| !s.is_empty()) {
                return sel;
            }
        }
        // 级别 3：策略表 conversation（场景策略单源）。
        if let Some(store) = &self.model_store {
            // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
            let partition = self.seat.partition_or_public(&self.data_dir);
            if let Some(model) = store
                .policy_get(&partition, "conversation")
                .filter(|s| !s.is_empty())
            {
                return model;
            }
            // 级别 3.5：策略未设置时回退本分区首个启用的对话模型。「模型已配置
            // 但未指定对话默认」的账号（新账号首次配置 / 存量账号）不应在建会话
            // 时报「未找到默认模型对应的 Provider」——级别 4 的装配期兜底属于启动
            // 时活跃账号，跨账号时该模型在当前分区索引里查不到。
            let models = store.list(&partition);
            if let Some(rec) = models
                .iter()
                .find(|r| r.enabled && r.kind == "chat")
                .or_else(|| models.iter().find(|r| r.enabled))
            {
                return rec.id.clone();
            }
        }
        // 级别 4/5：env / 硬编码兜底（build_state 装配期解析；P2-d-3 收敛硬编码）。
        self.default_model.clone()
    }

    /// 会话权限模式注册表（供路由读取/切换）。
    pub fn session_modes(&self) -> &Arc<crate::sessions::mode::SessionModeRegistry> {
        &self.session_modes
    }

    /// 为工作流引擎构造独立子智能体宿主（workflow 集成层，见 `workflow/adapter.rs`）。
    ///
    /// 复用子智能体装配链路（装配依赖快照 / 内置工具 / catalog / sidechain
    /// transcript / spawn 配额），但与任何会话解耦：不注入父级审批组件与 plan
    /// 门禁——子代理无审批通道，审批请求不挂起（无人值守 fail-closed），
    /// 工具执行按子装配权限模式自动决策。
    pub fn workflow_subagent_host(
        &self,
        partition: &ava_harness::transcript::UserPartition,
        workspace_path: &Path,
    ) -> Result<Arc<dyn SubAgentHost>, String> {
        let ws_path = ava_harness::transcript::canonical_workspace_root(workspace_path);
        // 项目级持久化目录：子 Agent sidechain transcript 与 todo 共用（对齐会话侧）。
        let store_dir = ava_harness::transcript::SessionStore::in_partition(partition, &ws_path)
            .map(|s| s.store_dir)
            .unwrap_or_else(|_| partition.projects());
        let mut catalog = ava_harness::agents::AgentCatalog::new();
        catalog.register_all(ava_harness::agents::builtin_agents());
        let host = crate::subagent::SubAgentHostImpl::new(
            self.assembly_deps(partition, None),
            ws_path,
            self.resolve_default_model(partition, None),
        )
        .with_catalog(Arc::new(catalog))
        .with_store_dir(store_dir);
        Ok(Arc::new(host))
    }

    /// 会话持久化数据目录（懒恢复路径使用；M10e 随路径删除）。
    #[allow(dead_code)]
    pub(crate) fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }

    /// 为智能体团队成员构建独立 run 句柄（M10d-2：成员回合经 run_host 路径驱动）。
    ///
    /// 团队成员是**对等的主智能体**（与主会话同级），复用主会话装配（`RegistryScope::TeamMember`
    /// 注册表排除 goal 与子 Agent 编排工具），但：
    /// - 绑定团队公共工作空间（`workspace_path` 为团队共享根，全体成员一致）。
    /// - 注入 `additional_tools`（团队模块的 `team_task_*` / `consensus_*`），由调用方
    ///   为每个成员构造后传入，`SessionService` 不感知其语义。
    /// - `briefing`（静态简报：身份/花名册/协作约定）入句柄绑定 `agent_prompt`；动态
    ///   状态快照由调度器每轮经 `RunInput.agent_prompt` 注入。
    /// - 无人值守：装配即固定 Full 审批档（全部放行，R4 收敛）、plan 提议自动批准
    ///   （`TaskAutoPlanApprover`）、提问降级固定应答（`handle_assembly` 按
    ///   `session_type="team_member"` 分流）——成员无人审批，走全局 WS 审批器会被
    ///   600s 超时反复拖住。
    /// - `todo_store_path`：成员 TodoWrite 落盘路径（团队工作空间内按成员隔离）。
    ///
    /// 返回已激活的 `SessionRunHandle`（注册进 host + 广播通道就绪，可 subscribe）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn build_team_member_handle(
        &self,
        partition: &UserPartition,
        workspace_path: &Path,
        transcript: ava_harness::transcript::Session,
        additional_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
        todo_store_path: PathBuf,
        briefing: String,
        model_override: Option<String>,
    ) -> Result<Arc<crate::session_run::SessionRunHandle>, String> {
        let ws = ava_harness::transcript::canonical_workspace_root(workspace_path);
        let sid = transcript.session_id.clone();
        let handle = handle_assembly::build_run_handle(
            self,
            partition,
            &ws,
            &sid,
            "team_member",
            transcript,
            RegistryScope::TeamMember,
            additional_tools,
            /*agent_name*/ None,
            /*agent_prompt*/ Some(briefing),
            /*todo_store_path*/ Some(todo_store_path),
            /*approver_override*/ None,
            /*steering_override*/ None,
            model_override,
        )
        .await?;
        // 成员会话独立 trace 根（一会话一 trace）：不属于主会话 trace。
        self.runtime
            .set_session_anchor(&sid, ava_telemetry::SessionTraceAnchor::new_root(&sid));
        handle_assembly::activate_run_handle(self, &handle, "startup", None).await?;
        Ok(handle)
    }

    /// 构建 ACP 会话 run 句柄（acp 域专用入口，M10d-3）。
    ///
    /// `session/new` / `session/load` / `session/resume` 共用：transcript 由调用方
    /// 准备（新建 `Session::start`，恢复 `SessionStore::load`），此处装配
    /// `session_type="acp"` 的 run 句柄并激活（注册 host + 广播通道 +
    /// session_start 钩子）。审批经 `approver`（per-session `DelegatingApprover`）
    /// 转发 ACP `session/request_permission`；plan/question/directory 走
    /// unattended 降级（ACP 协议无对应回填方法，见 `build_run_handle`）。
    pub(crate) async fn build_acp_handle(
        &self,
        partition: &UserPartition,
        workspace_path: &Path,
        transcript: ava_harness::transcript::Session,
        additional_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
        approver: Arc<dyn Approver>,
    ) -> Result<Arc<crate::session_run::SessionRunHandle>, String> {
        let ws = ava_harness::transcript::canonical_workspace_root(workspace_path);
        let sid = transcript.session_id.clone();
        let handle = handle_assembly::build_run_handle(
            self,
            partition,
            &ws,
            &sid,
            "acp",
            transcript,
            RegistryScope::Session,
            additional_tools,
            /*agent_name*/ None,
            /*agent_prompt*/ None,
            /*todo_store_path*/ None,
            Some(approver),
            /*steering_override*/ None,
            /*model_override*/ None,
        )
        .await?;
        // ACP 会话独立 trace 根（一会话一 trace）。
        self.runtime
            .set_session_anchor(&sid, ava_telemetry::SessionTraceAnchor::new_root(&sid));
        handle_assembly::activate_run_handle(self, &handle, "startup", None).await?;
        Ok(handle)
    }

    /// 注册运行时兜底 Provider（M10d-3 stdio ACP）。
    ///
    /// 外部集成模式（`AVA_ACP_STDIO=1`）不依赖 providers 表：env 派生的
    /// OpenAI 兼容 Provider 以单条模型路由挂进路由表 models 索引，保证句柄
    /// 装配期 `resolve_arc(default_model)` 可解析。默认模型已可解析时幂等跳过。
    pub fn register_fallback_provider(
        &self,
        name: &str,
        base_url: String,
        api_key: Option<String>,
    ) {
        {
            let router = self.router.lock().unwrap_or_else(PoisonError::into_inner);
            if router.resolve_arc(&self.default_model).is_some() {
                return;
            }
        }
        let provider: Arc<dyn Provider> =
            Arc::new(ava_providers::openai_compat::OpenAiClient::new(
                ava_providers::openai_compat::OpenAiConfig::new(base_url.clone(), api_key),
            ));
        // 裸模型名 = default_model 剥掉 `{name}:` 前缀；索引键 = default_model
        // （含前缀时），保证 `resolve_arc(default_model)` 精确命中。
        let bare = self
            .default_model
            .strip_prefix(&format!("{name}:"))
            .unwrap_or(&self.default_model)
            .to_string();
        let rec = crate::providers::ModelRecord {
            id: format!("{name}:{bare}"),
            provider_name: name.to_string(),
            model_id: bare.clone(),
            display_name: bare.clone(),
            base_url: Some(base_url),
            protocol: None,
            kind: "chat".into(),
            entry: crate::providers::entry_from_input(name, bare, None, None),
            source: "manual".into(),
            enabled: true,
            last_test_ok: None,
            last_test_at: None,
        };
        self.router
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .register_route_model(rec, provider);
    }

    /// 默认模型名（组队生成等工具级单次 LLM 调用使用）。
    ///
    /// 经读取链解析（P2-a-2，无会话上下文）：策略表 conversation → 装配期兜底。
    pub fn default_model_name(&self) -> String {
        // 程序化工具级调用（组队生成等，无请求身份上下文）：保留座位分区解析。
        self.resolve_default_model(&self.partition_for_current(), None)
    }

    /// 解析 provider（`model` 缺省走默认模型读取链；无路由或模型为空返回 `None`）。
    ///
    /// 供会话外部的工具级 LLM 调用（如组队生成）复用路由表，返回 `Arc` 避免
    /// 调用方跨 await 持锁。
    pub fn resolve_provider(&self, model: Option<&str>) -> Option<Arc<dyn Provider>> {
        let model = model.map(str::to_string).unwrap_or_else(|| {
            // 程序化工具级调用（无请求身份上下文）：保留座位分区解析。
            self.resolve_default_model(&self.partition_for_current(), None)
        });
        if model.is_empty() {
            return None;
        }
        self.router
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resolve_arc(&model)
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
    /// 装配层与 bin 路由层调用点用它把分区传给已显式化（带 `&UserPartition`）
    /// 的入口方法；B4 路由层下传 Identity 后降级回收为 `pub(crate)` 并移除。
    pub fn partition_for_current(&self) -> UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 创建新会话（`workspace_path` 缺省用默认工作空间根；`session_type` 标识来源，
    /// 普通会话为 `"chat"`，渠道会话为 `"wechat"`/`"dingtalk"`/`"feishu"`）。
    ///
    /// 程序化创建方（渠道/任务/群聊/团队成员/a2a）创建即有消息或绑定在途，
    /// 走 [`SessionMaterialization::OnCreate`] 立即落盘。
    pub async fn create(
        &self,
        partition: &UserPartition,
        workspace_path: Option<&str>,
        session_type: &str,
    ) -> Result<SessionInfo, String> {
        self.create_with_tools(partition, workspace_path, session_type, Vec::new())
            .await
    }

    /// 创建交互会话（前端「新建会话」）：lazy creation，对齐 dsh
    /// session-persistence-jsonl 的 unmaterialized 语义——创建仅登记进程内
    /// pending 元信息（`list`/`get` 立即可见），**零磁盘足迹**；首次发送成功
    /// 开跑时转正（meta 落盘，JSONL 由回合首条用户消息的 append 天然创建）；
    /// 进程在此之前崩溃/重启 = 会话从未存在（幽灵会话的时序缺陷由此根除：
    /// 不存在「JSONL 已落盘、meta 未写」的中间态）。
    pub async fn create_chat(
        &self,
        partition: &UserPartition,
        workspace_path: Option<&str>,
    ) -> Result<SessionInfo, String> {
        self.create_impl(
            partition,
            workspace_path,
            "chat",
            Vec::new(),
            SessionMaterialization::OnFirstSend,
            /*parent_session_id*/ None,
            /*preallocated_id*/ None,
        )
        .await
    }

    /// 创建会话并注入会话级附加工具（群聊工具集等按会话装配的工具集）。
    ///
    /// 与 [`Self::create`] 一致，仅多出 `additional_tools`（追加到主注册表，
    /// 不影响子 Agent 工具面）。群聊会话（`session_type == "group_chat"`）以
    /// [`RegistryScope::GroupChat`] 作用域构建注册表（排除 goal 与子 Agent 编排工具）。
    pub async fn create_with_tools(
        &self,
        partition: &UserPartition,
        workspace_path: Option<&str>,
        session_type: &str,
        additional_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
    ) -> Result<SessionInfo, String> {
        self.create_impl(
            partition,
            workspace_path,
            session_type,
            additional_tools,
            SessionMaterialization::OnCreate,
            /*parent_session_id*/ None,
            /*preallocated_id*/ None,
        )
        .await
    }

    /// butler 派发 worker 创建（三段式准入步，设计 §5.2.2）：标准会话
    /// （`"chat"` 类型，不新增 worker 会话类型）+ `meta.parent_session_id`
    /// 派发标记（D3/§5.3.1 对账依据）+ 预生成 id（roster provision 已以该 id
    /// 落盘 flush，create 采用同一 id——崩溃孤儿可对账，session_id 永不复用）。
    /// 创建即落盘（OnCreate，程序化会话），任务摘要作为会话标题。
    pub async fn create_delegated(
        &self,
        partition: &UserPartition,
        workspace_path: &str,
        parent_session_id: &str,
        title: &str,
        preallocated_id: &str,
    ) -> Result<SessionInfo, String> {
        let info = self
            .create_impl(
                partition,
                Some(workspace_path),
                "chat",
                Vec::new(),
                SessionMaterialization::OnCreate,
                Some(parent_session_id),
                Some(preallocated_id),
            )
            .await?;
        // 任务摘要作为标题；失败仅告警（标题不影响派发链路，默认名可用）。
        if let Err(e) = self.rename(partition, &info.id, title).await {
            tracing::warn!(session = %info.id, error = %e, "worker 会话标题写入失败");
        }
        Ok(info)
    }

    // create_impl 聚合会话创建的全部维度（分区/工作区/类型/工具/物化/父会话/
    // 预分配 id），是内部统一入口而非零散 API，豁免参数数量上限。
    #[allow(clippy::too_many_arguments)]
    async fn create_impl(
        &self,
        partition: &UserPartition,
        workspace_path: Option<&str>,
        session_type: &str,
        additional_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
        materialization: SessionMaterialization,
        parent_session_id: Option<&str>,
        preallocated_id: Option<&str>,
    ) -> Result<SessionInfo, String> {
        // butler 会话（总管家）：跨工作空间虚拟根 `<AVA_HOME>/butler`，transcript
        // 落保留目录 `projects/_butler/`（不参与指纹哈希，设计 §5.8）；其余会话
        // 照常按工作空间指纹隔离。
        let (ws, workspace_id, store) = if session_type == crate::butler::BUTLER_SESSION_TYPE {
            let ws = ava_harness::transcript::canonical_workspace_root(
                &self.data_dir.join(crate::butler::BUTLER_DIR),
            );
            (
                ws,
                ava_harness::transcript::BUTLER_PROJECT_DIR.to_string(),
                SessionStore::butler_in(partition).map_err(|e| e.to_string())?,
            )
        } else {
            let ws = match workspace_path {
                Some(p) => PathBuf::from(p),
                None => {
                    // 缺省工作空间是会话 cwd、前端文件树与终端的共同根，必须落盘：
                    // 仅算路径不建目录时，新用户首会话的文件树报 `not a directory`、
                    // 终端报 `os error 3`（历史事故形态）。
                    let dir = default_workspace_for(partition);
                    std::fs::create_dir_all(&dir)
                        .map_err(|e| format!("创建缺省工作空间 {} 失败: {e}", dir.display()))?;
                    dir
                }
            };
            let ws = ava_harness::transcript::canonical_workspace_root(&ws);
            let workspace_id = ava_harness::transcript::project_dir_for(&ws);
            let store = SessionStore::in_partition(partition, &ws).map_err(|e| e.to_string())?;
            (ws, workspace_id, store)
        };
        // 预生成会话 id（纯内存，`Session::start` 不触盘）：取 id 供 goal_store
        // 会话级隔离与句柄装配使用（goal 工具需在 id 已知时解析 goal.json，避免
        // 同工作区多会话同名目标互相覆盖）。
        let pre_session = store.session(false).map_err(|e| e.to_string())?;
        // 三段式派发预留：roster 已以预生成 id 落盘 flush，create 采用同一 id
        //（同步重算 transcript 路径，id 永不复用）。
        let pre_session = match preallocated_id {
            Some(id) => pre_session
                .with_session_id(id.to_string())
                .map_err(|e| e.to_string())?,
            None => pre_session,
        };
        let id = pre_session.session_id.clone();
        // Eager：落盘一条会话起始 notice（历史重载可见；句柄装配以该 transcript
        // 为初始状态）。Lazy：transcript 置空，历史从首条用户消息开始（首次
        // append 时文件才创建，对齐 dsh「first append materializes」）。
        let pre_session = match materialization {
            SessionMaterialization::OnCreate => {
                let mut pre_session = pre_session;
                pre_session
                    .append_notice(
                        &ava_harness::transcript::next_uuid(),
                        "session_start",
                        "会话已创建",
                    )
                    .map_err(|e| e.to_string())?;
                pre_session
            }
            SessionMaterialization::OnFirstSend => pre_session,
        };
        // 会话 trace 锚点（一会话一 trace）：在创建请求的 span 内捕获当前
        // SpanContext，后续回合 spawn 据此挂接同一 trace。
        let trace_anchor = ava_telemetry::SessionTraceAnchor::capture_current();
        tracing::info!(
            workspace = %ws.to_string_lossy(),
            session = %id,
            default_model = %self.default_model,
            ?materialization,
            "create: 创建会话（使用默认模型）",
        );
        // M10c-3：harness 句柄装配（run 主链路唯一入口）。
        // 工具面/提示词/压缩在 `start_run` 装配期产出；激活（注册 host + 广播
        // 通道 + SessionStart(startup)）见 activate_run_handle。指令 notice
        // 已迁至 instructions source 首轮基线注入回调（on_first_baseline）。
        let handle = handle_assembly::build_run_handle(
            self,
            partition,
            &ws,
            &id,
            session_type,
            pre_session,
            Self::scope_for_session_type(session_type),
            additional_tools,
            // 主会话（未绑定专家）默认以 "Ava" 定格 user 消息 agent_name：
            // 保证历史轮身份不随后续智能体切换被重贴标签（fallback 到当前
            // activeAgent 只在真正缺标记时兜底）。
            /*agent_name*/
            Some("Ava".to_string()),
            /*agent_prompt*/ None,
            /*todo_store_path*/ None,
            /*approver_override*/ None,
            /*steering_override*/ None,
            /*model_override*/ None,
        )
        .await?;
        self.runtime.set_session_anchor(&id, trace_anchor);
        handle_assembly::activate_run_handle(self, &handle, "startup", None).await?;
        let workspace_path = ws.to_string_lossy().to_string();
        let now = now_str();

        let meta = SessionMeta {
            title: "新会话".to_string(),
            workspace_id: workspace_id.clone(),
            workspace_path: workspace_path.clone(),
            session_type: session_type.to_string(),
            updated_at: now.clone(),
            agent_type: None,
            model_selection: None,
            parent_session_id: parent_session_id.map(String::from),
        };
        match materialization {
            SessionMaterialization::OnCreate => self.update_meta(partition, &id, meta),
            SessionMaterialization::OnFirstSend => {
                // 未落盘登记（进程内可见；转正点在 runtime.submit 的 Started 分支）。
                // 登记携带创建时登录用户：列表/详情仅对同登录态可见（用户级数据隔离）。
                self.runtime
                    .pending_sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        id.clone(),
                        PendingEntry {
                            meta,
                            owner: partition.uid().map(std::sync::Arc::from),
                        },
                    );
            }
        }
        Ok(SessionInfo {
            id,
            title: "新会话".to_string(),
            workspace_id,
            workspace_path,
            session_type: session_type.to_string(),
            updated_at: now,
            agent_type: None,
            model_selection: None,
            archived_at: None,
        })
    }

    /// 丢弃会话内存句柄（不取消活跃 run、不清理广播表）。
    ///
    /// 渠道 `/new` 与自动建会话在绑定落盘后调用：创建期预装配的句柄不含会话级
    /// 工具（装配时绑定尚未写盘），废弃后首条消息走水合路径按绑定重建工具面
    /// （与重启恢复同源，绑定文件为单一事实源）。
    pub fn drop_run_handle(&self, session_id: &str) {
        // 唤醒预算计数随句柄清理连带删（方案 §6；重启恢复后计数从零起算）。
        self.reset_wake_budget(session_id);
        if let Some(host) = self.runtime.run_host.get() {
            host.remove(session_id);
        }
    }

    /// 按会话元信息推导恢复时的注册表作用域与附加工具。
    ///
    /// 群聊会话（`session_type == "group_chat"`）：以 [`RegistryScope::GroupChat`]
    /// 作用域恢复，并经群聊服务重建群工具集（`restore_toolkit`，与创建路径对称）；
    /// 群聊服务不可用或会话未绑定群时降级为空附加工具并告警——仍保持 GroupChat
    /// 作用域，确保编排/goal 工具不回流。
    async fn restore_scope_and_tools(
        &self,
        partition: &UserPartition,
        session_type: &str,
        session_id: &str,
    ) -> (RegistryScope, Vec<Arc<dyn ava_harness::tool::AgentTool>>) {
        if session_type != "group_chat" {
            // 渠道会话（feishu/dingtalk/wechat）：重启水合后按会话 id 反查渠道
            // 绑定，重建会话级 ChannelInfo 工具（与创建路径注入对称，跨重启
            // 不丢工具面）。非渠道会话 / 未命中绑定 → 空附加工具。
            if let Some(cs) = self
                .channel_service
                .get()
                .and_then(std::sync::Weak::upgrade)
            {
                let tools = cs.restore_session_tools(session_id);
                if !tools.is_empty() {
                    return (RegistryScope::Session, tools);
                }
            }
            return (RegistryScope::Session, Vec::new());
        }
        match self.group_chat.get().and_then(std::sync::Weak::upgrade) {
            Some(gc) => match gc.restore_toolkit(partition, session_id) {
                Some(tools) => (RegistryScope::GroupChat, tools),
                None => {
                    tracing::warn!(
                        session = %session_id,
                        "group session restore: no group binding, fallback to empty group tools"
                    );
                    (RegistryScope::GroupChat, Vec::new())
                }
            },
            None => {
                tracing::warn!(
                    session = %session_id,
                    "group session restore: group chat service unavailable, fallback to empty group tools"
                );
                (RegistryScope::GroupChat, Vec::new())
            }
        }
    }

    /// 列出所有**未归档**会话（扫描 projects 目录下 jsonl，按更新时间倒序）。
    ///
    /// 排除编排节点内部会话（session_type == "orchestration"）：它们是编排图
    /// Agent 节点的执行载体，不属于用户聊天列表；同样排除 butler 总管家常驻
    /// 会话（悬浮窗专属视图，主列表不可见）。
    ///
    /// 归档会话同样排除——对齐 dsh 的 `archivedSessionIds` 语义：归档只是从
    /// 分组视图隐藏，数据完整保留，经 [`Self::list_archived`] 查看、
    /// [`Self::unarchive`] 原位恢复。
    pub async fn list(&self, partition: &UserPartition) -> Vec<SessionInfo> {
        self.list_all(partition)
            .await
            .into_iter()
            .filter(|i| i.archived_at.is_none())
            .collect()
    }

    /// 列出所有**已归档**会话（按归档时间倒序；设置页「历史归档」数据源）。
    pub async fn list_archived(&self, partition: &UserPartition) -> Vec<SessionInfo> {
        let mut archived: Vec<SessionInfo> = self
            .list_all(partition)
            .await
            .into_iter()
            .filter(|i| i.archived_at.is_some())
            .collect();
        archived.sort_by(|a, b| b.archived_at.cmp(&a.archived_at));
        archived
    }

    /// 全量会话清单（含归档；`list` / `list_archived` 的共同数据源）。
    ///
    /// 亦供工作空间移除级联归档使用：归档会话不在 [`Self::list`] 中，只用它
    /// 会漏掉已归档会话。
    pub async fn list_all(&self, partition: &UserPartition) -> Vec<SessionInfo> {
        let meta = self.load_meta(partition);
        // 归档状态来自独立文件（非 meta 缓存），一次读盘供全表标注。
        let archived = self.archive_store(partition).load();
        let mut infos = Vec::new();
        let projects = partition.projects();
        if let Ok(entries) = std::fs::read_dir(&projects) {
            for dir in entries.filter_map(std::result::Result::ok) {
                let workspace_id = dir.file_name().to_string_lossy().to_string();
                let store_dir = dir.path();
                if let Ok(files) = std::fs::read_dir(&store_dir) {
                    for file in files.filter_map(std::result::Result::ok) {
                        let p = file.path();
                        if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                            continue;
                        }
                        let Some(id) = p.file_stem().and_then(|s| s.to_str()).map(String::from)
                        else {
                            continue;
                        };
                        let m = meta.get(&id).cloned();
                        if m.as_ref().is_some_and(|m| {
                            m.session_type == "orchestration"
                                || m.session_type == crate::butler::BUTLER_SESSION_TYPE
                        }) {
                            continue;
                        }
                        let title = m
                            .as_ref()
                            .map(|m| m.title.clone())
                            .unwrap_or_else(|| "新会话".to_string());
                        let workspace_path = m
                            .as_ref()
                            .map(|m| m.workspace_path.clone())
                            .unwrap_or_else(|| workspace_id.clone());
                        let session_type = m
                            .as_ref()
                            .map(|m| m.session_type.clone())
                            .unwrap_or_else(|| "chat".to_string());
                        let agent_type = m.as_ref().and_then(|m| m.agent_type.clone());
                        let model_selection = m.as_ref().and_then(|m| m.model_selection.clone());
                        let archived_at = archived.get(&id).cloned();
                        let updated_at = m
                            .map(|m| m.updated_at)
                            .unwrap_or_else(|| file_mtime_str(&p));
                        infos.push(SessionInfo {
                            id,
                            title,
                            workspace_id: workspace_id.clone(),
                            workspace_path,
                            session_type,
                            updated_at,
                            agent_type,
                            model_selection,
                            archived_at,
                        });
                    }
                }
            }
        }
        // lazy creation：合并进程内未落盘会话（对齐 dsh list 语义——materialized
        // artifacts plus created-but-unmaterialized sessions；其他进程不可见）。
        let pending = self
            .runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, m) in pending.iter() {
            if m.owner.as_deref() != partition.uid() {
                continue;
            }
            if infos.iter().any(|i| &i.id == id) {
                continue;
            }
            infos.push(SessionInfo {
                id: id.clone(),
                title: m.meta.title.clone(),
                workspace_id: m.meta.workspace_id.clone(),
                workspace_path: m.meta.workspace_path.clone(),
                session_type: m.meta.session_type.clone(),
                updated_at: m.meta.updated_at.clone(),
                agent_type: m.meta.agent_type.clone(),
                model_selection: m.meta.model_selection.clone(),
                archived_at: archived.get(id).cloned(),
            });
        }
        // meta-only 合并：转正（meta 已落盘、pending 已清空）到首条 transcript
        // append（jsonl 创建）之间存在可见性窗口——文件驱动扫描找不到该会话，
        // 发送后的列表刷新恰好落入窗口时活跃会话会从侧边栏消失。union 补齐：
        // meta 中未被文件扫描 / pending 覆盖的条目同样入列（排除 orchestration /
        // butler，与文件扫描同款过滤）。
        for (id, m) in meta.iter() {
            if m.session_type == "orchestration"
                || m.session_type == crate::butler::BUTLER_SESSION_TYPE
            {
                continue;
            }
            if infos.iter().any(|i| &i.id == id) {
                continue;
            }
            infos.push(SessionInfo {
                id: id.clone(),
                title: m.title.clone(),
                workspace_id: m.workspace_id.clone(),
                workspace_path: m.workspace_path.clone(),
                session_type: m.session_type.clone(),
                updated_at: m.updated_at.clone(),
                agent_type: m.agent_type.clone(),
                model_selection: m.model_selection.clone(),
                archived_at: archived.get(id).cloned(),
            });
        }
        // 合并后统一排序：pending 会话（新建未落盘）的 updated_at 最新，必须排在最前，
        // 否则侧边栏按列表顺序分组时新会话会被排到末尾（分组被挤到滚动区底部）。
        infos.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        infos
    }

    /// 按 id 获取会话信息。
    pub async fn get(&self, partition: &UserPartition, id: &str) -> Result<SessionInfo, String> {
        let archived_at = self.archive_store(partition).load().get(id).cloned();
        let meta = self.load_meta(partition);
        if let Some(m) = meta.get(id).cloned() {
            return Ok(SessionInfo {
                id: id.to_string(),
                title: m.title,
                workspace_id: m.workspace_id,
                workspace_path: m.workspace_path,
                session_type: m.session_type,
                updated_at: m.updated_at,
                agent_type: m.agent_type,
                model_selection: m.model_selection,
                archived_at,
            });
        }
        // lazy creation：未落盘会话进程内可查（对齐 dsh）。
        self.pending_meta(partition, id)
            .map(|m| SessionInfo {
                id: id.to_string(),
                title: m.title,
                workspace_id: m.workspace_id,
                workspace_path: m.workspace_path,
                session_type: m.session_type,
                updated_at: m.updated_at,
                agent_type: m.agent_type,
                model_selection: m.model_selection,
                archived_at,
            })
            .ok_or_else(|| format!("未知会话: {id}"))
    }

    /// 归档会话（对齐 dsh `archiveSession`）：只写归档标记。
    ///
    /// **不删 transcript、不删 sidechain、不删 spill、不动工作空间账本**——
    /// 归档后会话从主列表隐藏，可经 [`Self::unarchive`] 原位恢复。
    ///
    /// 标记写入独立的 `sessions_archive.json`（非 meta 缓存）：归档是用户意图，
    /// 必须持久且不可从 transcript 重建。
    ///
    /// 运行中会话拒绝归档（对齐 dsh 的 `WorkspaceActiveSessionError`）：调用方
    /// 需先中断回合，避免归档后仍有 run 在写 transcript。
    pub async fn archive(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<SessionInfo, String> {
        if let Some(kind) = self.is_session_busy(id) {
            return Err(format!("会话正在运行（{kind}），请先停止后再归档"));
        }
        let mut meta = self.load_meta(partition);
        if !meta.contains_key(id) {
            // lazy creation：未落盘会话（新建未发送）无 meta，先转正再写归档标记，
            // 否则归档后既不在主列表也不在归档列表（凭空消失）。
            let pending = self
                .take_pending_meta(partition, id)
                .ok_or_else(|| format!("未知会话: {id}"))?;
            meta.insert(id.to_string(), pending);
            self.save_meta(partition, &meta);
        }
        self.archive_store(partition).archive(id, now_str());
        self.get(partition, id).await
    }

    /// 取消归档（对齐 dsh `unarchiveSession`）：清空归档标记，会话回到
    /// 主列表原位置（`updated_at` 未变，排序位置不变）。
    pub async fn unarchive(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<SessionInfo, String> {
        if !self.load_meta(partition).contains_key(id) && self.pending_meta(partition, id).is_none()
        {
            return Err(format!("未知会话: {id}"));
        }
        self.archive_store(partition).unarchive(id);
        self.get(partition, id).await
    }

    /// 物理删除会话（用户入口）：**仅允许对已归档会话执行**。
    ///
    /// 归档是「用户确认想彻底删除」的前置步骤（对齐 dsh 的两段式：先归档隐藏，
    /// 再在历史归档中显式彻底删除）。未归档会话一律拒绝，避免误删。
    ///
    /// lazy creation 未落盘会话无归档入口也无数据，丢弃进程内登记即完成删除。
    /// 系统内部清理（工作空间移除 / 编排节点清空）走 [`Self::delete_internal`]。
    pub async fn delete(&self, partition: &UserPartition, id: &str) -> Result<bool, String> {
        self.delete_with_mode(partition, id, DeleteMode::ArchivedOnly)
            .await
    }

    /// 物理删除会话（系统内部清理入口）：跳过归档前置校验。
    ///
    /// 仅限「无用户数据可毁」的内部清理场景：工作空间移除级联清空、编排节点
    /// 会话回收。用户可见会话一律走 [`Self::delete`] 的两段式。
    pub async fn delete_internal(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<bool, String> {
        self.delete_with_mode(partition, id, DeleteMode::Internal)
            .await
    }

    async fn delete_with_mode(
        &self,
        partition: &UserPartition,
        id: &str,
        mode: DeleteMode,
    ) -> Result<bool, String> {
        // 归档前置校验：未归档的用户会话不允许删除。
        let meta = self.load_meta(partition);
        if mode == DeleteMode::ArchivedOnly {
            let archived = self.archive_store(partition).load();
            match meta.get(id) {
                Some(_) if archived.contains_key(id) => {}
                Some(_) => {
                    return Err("会话未归档，请先归档后再彻底删除".to_string());
                }
                None => {
                    // 未落盘会话：无 meta 即无数据，允许直接丢弃登记。
                    if self.pending_meta(partition, id).is_none() {
                        return Err(format!("未知会话: {id}"));
                    }
                }
            }
        }
        // P5：SessionEnd 钩子（对齐 claude-code 会话终结时机；删除会话 → reason=other）。
        // fire-and-forget，输出全部忽略；工作区未受信任或未配置钩子时零开销跳过。
        if let Some(m) = meta.get(id) {
            let ws = std::path::PathBuf::from(&m.workspace_path);
            if let Some(hooks) = self.build_hook_runner(partition, &ws, id, None) {
                hooks
                    .run(
                        ava_harness::hooks::HookEvent::SessionEnd,
                        Some(ava_harness::hooks::SessionEndReason::Other.as_str()),
                        ava_harness::hooks::session_end_input(
                            ava_harness::hooks::SessionEndReason::Other,
                        ),
                    )
                    .await;
            }
        }
        // 删除前广播 Tombstone（§9-4）：多端观看的其他订阅端收到后收边（列表移除 /
        // 跳转）；本端发起删除的路径已自行路由，前端按事件幂等处理（删除后再收同样事件无副作用）。
        if let Some(tx) = self
            .runtime
            .broadcast
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
        {
            let _ = tx.send(SessionEvent::Tombstone {
                message: "session deleted".to_string(),
            });
        }
        // run 宿主注销：取消活跃 run（未注入插话 / 未决审批随宿主清理）+ 句柄移除。
        if let Some(host) = self.runtime.run_host.get() {
            host.cancel_run(id);
            host.remove(id);
        }
        // 唤醒预算计数随会话销毁清理（方案 §6）。
        self.reset_wake_budget(id);
        // 后台任务清理（阶段 C，根治点④）：会话销毁即终结其名下全部后台任务
        // （kill + 有界等待 settle + 移除记录），不留跨会话残留进程。
        let cleaned = ava_toolkit::background::BackgroundManager::shared()
            .registry()
            .cleanup_owner(&ava_toolkit::jobs::SessionId::new(id))
            .await;
        if cleaned > 0 {
            tracing::debug!(session = %id, cleaned, "background jobs cleaned up on session delete");
        }
        // 工具结果 spill 清理：文件生命周期 = 会话生命周期（对齐 jobs 目录
        // 先例；root 与装配注入一致 `<分区根>/spill`）。
        ava_toolkit::SpillService::new(partition.spill()).remove_owner(&ava_toolkit::SpillOwner {
            session_id: ava_toolkit::jobs::SessionId::new(id),
        });
        // 本轮改动摘要随会话删除清空（内存 + sidecar 落盘文件，生命周期一致）。
        self.runtime.changes.clear_session(id);
        if let Some(path) = self.changes_sidecar_path(partition, id) {
            crate::session_run::changes::persist::delete(&path);
        }
        self.clear_pending_approvals(id);
        self.runtime
            .broadcast
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.runtime.browser_broadcast.write().await.remove(id);
        self.runtime
            .session_anchors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);

        // lazy creation：未落盘会话仅登记在内存，移除登记即完成删除（无文件可清）。
        self.runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        let mut meta = self.load_meta(partition);
        meta.remove(id);
        self.save_meta(partition, &meta);
        // 归档标记同步清理（否则归档列表残留幽灵条目）。
        self.archive_store(partition).forget(id);
        if let Some(path) = find_session_path(partition, id) {
            // sidechain GC（P1-4）：主会话删除时级联清理其项目目录的 subagents/
            // （先清理后移走 transcript，路径引用独立于文件所有权）。
            sidechain_gc::remove_session_sidechains(&path);
            // 移入回收站而非直接抹盘：误删有兜底窗口（保留期见 trash_gc）。
            trash_gc::move_to_trash(partition, &path);
        }
        Ok(true)
    }

    /// 重命名会话。
    pub async fn rename(
        &self,
        partition: &UserPartition,
        id: &str,
        title: &str,
    ) -> Result<SessionInfo, String> {
        let mut meta = self.load_meta(partition);
        if let Some(m) = meta.get_mut(id) {
            m.title = title.to_string();
            m.updated_at = now_str();
            let info = SessionInfo {
                id: id.to_string(),
                title: m.title.clone(),
                workspace_id: m.workspace_id.clone(),
                workspace_path: m.workspace_path.clone(),
                session_type: m.session_type.clone(),
                updated_at: m.updated_at.clone(),
                agent_type: m.agent_type.clone(),
                model_selection: m.model_selection.clone(),
                archived_at: self.archive_store(partition).load().get(id).cloned(),
            };
            self.save_meta(partition, &meta);
            return Ok(info);
        }
        drop(meta);
        // lazy creation：未落盘会话仅改进程内登记的 title，随首次发送转正落盘。
        let mut pending = self
            .runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let m = pending
            .get_mut(id)
            .filter(|p| p.owner.as_deref() == partition.uid())
            .ok_or_else(|| format!("未知会话: {id}"))?;
        m.meta.title = title.to_string();
        m.meta.updated_at = now_str();
        Ok(SessionInfo {
            id: id.to_string(),
            title: m.meta.title.clone(),
            workspace_id: m.meta.workspace_id.clone(),
            workspace_path: m.meta.workspace_path.clone(),
            session_type: m.meta.session_type.clone(),
            updated_at: m.meta.updated_at.clone(),
            agent_type: m.meta.agent_type.clone(),
            model_selection: m.meta.model_selection.clone(),
            archived_at: None,
        })
    }

    /// 从会话指定消息处创建分支：复制截至该消息（含）的全部 transcript items 到
    /// 一个独立新会话（对齐 claude-code `--fork-session` 的「血缘延续但独立 id」）。
    ///
    /// - 新会话沿用源会话的工作空间 / 类型 / 智能体绑定（绑定随引擎恢复自动生效），
    ///   title 缺省为「{原题} · 分支」。
    /// - 不复制 goal / todos / 未决审批（会话级隔离，分支后由新会话自行演化）。
    /// - 新会话不进内存注册表：用户首次发消息时经 `get_or_load_handle` 惰性恢复，
    ///   与既有恢复链路保持单一来源。
    /// - `message_id` 为 transcript item uuid（前端 `Message.id`），须存在于源会话。
    pub async fn fork_session(
        &self,
        partition: &UserPartition,
        id: &str,
        message_id: &str,
        title: Option<String>,
    ) -> Result<SessionInfo, String> {
        {
            let busy = self
                .runtime
                .busy_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if busy.get(id).copied().is_some_and(BusyKind::blocks_manual_action) {
                return Err("会话运行中，请等待当前回合结束后再创建分支".to_string());
            }
        }
        let meta = self.load_meta(partition);
        let m = meta
            .get(id)
            .cloned()
            .ok_or_else(|| format!("未知会话: {id}"))?;
        let path = find_session_path(partition, id).ok_or_else(|| format!("未知会话: {id}"))?;
        let mut items = ava_harness::transcript::read_items(&path).map_err(|e| e.to_string())?;
        // 克隆去重（RFC A-7 v1.1 §8.2）：uuid 唯一性范围 = 单会话文件内，fork 把
        // 源会话前缀克隆进新文件时须守住该不变量——同 uuid 重复行只克隆首条
        // （与 messages() 读取侧保留首条的语义一致）。
        let mut seen = std::collections::HashSet::new();
        items.retain(|it| match it.uuid.as_deref() {
            Some(u) => seen.insert(u.to_string()),
            None => true,
        });
        let cut = items
            .iter()
            .position(|it| it.uuid.as_deref() == Some(message_id))
            .ok_or_else(|| format!("未知消息: {message_id}"))?;
        // 同一工作空间 → 同一 project 目录（分支会话与源会话并列存放）。
        let ws = std::path::PathBuf::from(&m.workspace_path);
        let store = SessionStore::in_partition(partition, &ws).map_err(|e| e.to_string())?;
        let mut branch =
            ava_harness::transcript::Session::start(&store.store_dir, &store.workspace_root)
                .map_err(|e| e.to_string())?;
        for item in &items[..=cut] {
            branch.append(item.clone()).map_err(|e| e.to_string())?;
        }
        let new_id = branch.session_id.clone();
        let now = now_str();
        let title = title.unwrap_or_else(|| format!("{} · 分支", m.title));
        self.update_meta(
            partition,
            &new_id,
            SessionMeta {
                title: title.clone(),
                workspace_id: m.workspace_id.clone(),
                workspace_path: m.workspace_path.clone(),
                session_type: m.session_type.clone(),
                updated_at: now.clone(),
                agent_type: m.agent_type.clone(),
                model_selection: m.model_selection.clone(),
                // 分支会话不继承派发关系：parent 语义是「派发来源」，分支
                // 由 fork 动作产生，是否仍受 butler 监督由台账对账裁决。
                parent_session_id: None,
            },
        );
        tracing::info!(
            source = %id,
            branch = %new_id,
            message_id = %message_id,
            items = cut + 1,
            "fork_session: 已创建分支会话"
        );
        Ok(SessionInfo {
            id: new_id,
            title,
            workspace_id: m.workspace_id,
            workspace_path: m.workspace_path,
            session_type: m.session_type,
            updated_at: now,
            agent_type: m.agent_type,
            model_selection: m.model_selection,
            // 分支是独立新会话，不继承归档状态。
            archived_at: None,
        })
    }

    /// 读取会话消息（映射为前端 Message 结构）。
    ///
    /// 分叉版本元数据（旧版 regenerate 产生的历史分叉）：按血缘 parent →
    /// children 找出「非 meta user 直接子节点 ≥ 2」的锚点，消息沿 parent 链
    /// 向上定位最近锚点后附 `branch`（版本号/总数/锚点），前端据此分组并切换
    /// 对比。当前没有产生新分叉的入口（重试走 `RunSource::Retry`，另起一条线
    /// 用 fork 新会话），此段仅服务存量 transcript。
    pub fn messages(&self, partition: &UserPartition, id: &str) -> Result<Vec<MessageDto>, String> {
        let Some(path) = find_session_path(partition, id) else {
            // lazy creation：未落盘会话无 transcript，返回空历史（前端新建即打开）。
            if self.pending_meta(partition, id).is_some() {
                return Ok(Vec::new());
            }
            return Err(format!("未知会话: {id}"));
        };
        let items = Self::read_deduped_items(&path)?;
        let project_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let (by_uuid, children) = Self::bloodline_index(&items);
        let mut messages: Vec<MessageDto> = items
            .iter()
            .filter_map(|item| item_to_message(item, id, &project_dir, &by_uuid))
            .collect();
        Self::attach_branch_meta(&mut messages, &by_uuid, &children);
        Ok(messages)
    }

    /// 读取会话消息窗口（游标分页，`before` 旧方向收 `max_turns` 个完整轮次）。
    ///
    /// `before` 为前端已加载最旧消息的 transcript uuid（空 = 从末尾收最新一页）；
    /// `max_turns` 单位为轮次（user 消息开启一轮，单轮可含数十条工具/notice/
    /// assistant 消息），页边界不切割轮次。返回时间升序的窗口消息与 `has_more`
    /// （游标方向仍有更早轮次）。血缘索引仍全量构建（branch 元数据仅依赖
    /// by_uuid/children，与窗口无关）；投影仅覆盖窗口条目，sidechain 回读等
    /// 重投影开销不随会话长度线性放大。
    pub fn messages_page(
        &self,
        partition: &UserPartition,
        id: &str,
        max_turns: usize,
        before: Option<&str>,
    ) -> Result<(Vec<MessageDto>, bool), String> {
        let Some(path) = find_session_path(partition, id) else {
            // lazy creation：未落盘会话无 transcript，返回空页（前端新建即打开）。
            if self.pending_meta(partition, id).is_some() {
                return Ok((Vec::new(), false));
            }
            return Err(format!("未知会话: {id}"));
        };
        let items = Self::read_deduped_items(&path)?;
        let project_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let (by_uuid, children) = Self::bloodline_index(&items);
        let (mut messages, has_more) =
            project_message_window(&items, id, &project_dir, &by_uuid, max_turns, before)?;
        Self::attach_branch_meta(&mut messages, &by_uuid, &children);
        Ok((messages, has_more))
    }

    /// 读取会话 transcript 并去重（RFC A-7 v1.1 §8.2 裁决二）：uuid 唯一性范围 =
    /// 单会话文件内，同 uuid 重复行（崩溃追加窗口等异常）保留首条——append-only
    /// 语义下先落盘为准；无 uuid 的旧条目不参与去重（逐条保留）。
    fn read_deduped_items(
        path: &Path,
    ) -> Result<Vec<ava_harness::transcript::TranscriptItem>, String> {
        let mut items = ava_harness::transcript::read_items(path).map_err(|e| e.to_string())?;
        let mut seen = std::collections::HashSet::new();
        items.retain(|it| match it.uuid.as_deref() {
            Some(u) => seen.insert(u.to_string()),
            None => true,
        });
        Ok(items)
    }

    /// 构建血缘索引（uuid → item / parent → children）：branch 元数据、工具参数
    /// 反查与分页窗口共用同一索引，保证消息序列与元数据一致。
    fn bloodline_index(
        items: &[ava_harness::transcript::TranscriptItem],
    ) -> (
        HashMap<&str, &ava_harness::transcript::TranscriptItem>,
        HashMap<&str, Vec<&ava_harness::transcript::TranscriptItem>>,
    ) {
        let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
            .iter()
            .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
            .collect();
        let mut children: HashMap<&str, Vec<&ava_harness::transcript::TranscriptItem>> =
            HashMap::new();
        for item in items {
            if let Some(parent) = item.parent_uuid.as_deref() {
                children.entry(parent).or_default().push(item);
            }
        }
        (by_uuid, children)
    }

    /// 为消息列表附分叉版本元数据（`branch`，见 [`Self::messages`]）。
    fn attach_branch_meta(
        messages: &mut [MessageDto],
        by_uuid: &HashMap<&str, &ava_harness::transcript::TranscriptItem>,
        children: &HashMap<&str, Vec<&ava_harness::transcript::TranscriptItem>>,
    ) {
        for msg in messages {
            let Some(item) = by_uuid.get(msg.id.as_str()) else {
                continue;
            };
            msg.branch = Self::branch_meta_of(item, by_uuid, children)
                .map(|(index, count, root)| BranchMetaDto { index, count, root });
        }
    }

    /// 沿 parent 链向上找最近分叉锚点，返回 `(版本号, 版本总数, 锚点 uuid)`；
    /// 不在任何分叉下返回 `None`。
    ///
    /// 锚点判定：「直接子节点中非 meta user 消息 ≥ 2」。旧版 regenerate 重跑先
    /// rewind 到用户消息的 parent 再重放同一输入，必然在锚点下追加一条新 user
    /// 消息，因此只有 user 兄弟数 >1 才是真分叉（现网已无该入口，仅存量数据）。
    /// 并行工具结果（多条 tool_result 同挂一条 assistant，属单次尝试的内部结构）
    /// 与轮边界链接竞态（user 与 assistant 同父）均不构成分叉，不再误报版本；
    /// meta user（钩子/插话注入）不参与计数。
    ///
    /// 版本号 = 条目回走途中遇到的第一个非 meta user（即所属轮次的 user 消息）
    /// 在锚点 user 子节点中的序位（1 起，transcript 文件顺序即版本顺序）；
    /// 回走越过本轮 user 才命中更高层锚点（分叉属于祖先轮次）或未经过任何
    /// user（链接旁路竞态）时不标版本。
    fn branch_meta_of<'a>(
        item: &ava_harness::transcript::TranscriptItem,
        by_uuid: &HashMap<&'a str, &'a ava_harness::transcript::TranscriptItem>,
        children: &HashMap<&str, Vec<&'a ava_harness::transcript::TranscriptItem>>,
    ) -> Option<(u32, u32, String)> {
        let is_turn_user = |it: &ava_harness::transcript::TranscriptItem| {
            it.message
                .as_ref()
                .is_some_and(|m| m.role == ava_harness::transcript::TranscriptRole::User)
                && it.is_meta != Some(true)
        };
        let mut cur = item;
        let mut turn_user: Option<String> = None;
        while let Some(parent_uuid) = cur.parent_uuid.as_deref() {
            if turn_user.is_none() && is_turn_user(cur) {
                turn_user = cur.uuid.clone();
            }
            let siblings = children.get(parent_uuid)?;
            let users: Vec<&str> = siblings
                .iter()
                .filter(|s| is_turn_user(s))
                .filter_map(|s| s.uuid.as_deref())
                .collect();
            if users.len() > 1 {
                let tu = turn_user.as_deref()?;
                let index = users.iter().position(|u| *u == tu)? as u32 + 1;
                return Some((index, users.len() as u32, parent_uuid.to_string()));
            }
            cur = by_uuid.get(parent_uuid)?;
        }
        None
    }

    /// 读取会话待办快照（阶段 D 事件化：优先投影 transcript `todo_write`
    /// notice last-write-wins；空流回退 `todos/<sessionId>.json` 旧文件）。
    ///
    /// transcript 路径与 [`Self::build_registry`] 的 `todo_store` 派生同源：
    /// workspace_path → SessionStore 项目目录 → `<sessionId>.jsonl` 反扫，
    /// 供前端会话恢复时拉取（对齐 Qbot「快照 + 增量事件」模式）。
    pub fn todos(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<Vec<serde_json::Value>, String> {
        let meta = self.load_meta(partition);
        let ws_path = match meta.get(id) {
            Some(m) => m.workspace_path.clone(),
            // lazy creation：未落盘会话无待办文件，返回空列表。
            None if self.pending_meta(partition, id).is_some() => return Ok(Vec::new()),
            None => return Err(format!("未知会话: {id}")),
        };
        let project_store_dir = ava_harness::transcript::SessionStore::in_partition(
            partition,
            std::path::Path::new(&ws_path),
        )
        .map(|s| s.store_dir)
        .unwrap_or_else(|_| partition.projects());
        // 事件流权威投影：transcript 有 todo_write 记录即 last-write-wins。
        let transcript_path = project_store_dir.join(format!("{id}.jsonl"));
        if let Some(payload) =
            ava_harness::transcript::last_notice_payload(&transcript_path, "todo_write")
        {
            return serde_json::from_str(&payload).map_err(|e| e.to_string());
        }
        // 空流回退旧文件（迁移期 seed 前数据）。
        let path = project_store_dir.join("todos").join(format!("{id}.json"));
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())
    }

    /// 读取会话最近一次落盘的上下文占用快照（`None` = 新会话 / 旧数据无 usage）。
    ///
    /// 供前端会话恢复时拉取：页面刷新 / 进程重启后无需等下一轮 `turn_end` 即可
    /// 恢复上下文占比 pill。活跃会话优先走 F 单一出口 `measure`（meter 投影
    /// 实时计算 `max_tokens` / `used_percent`，模型切换后不失真）；无实测基线
    /// （句柄刚激活未跑完一轮 / 恢复会话无 surface 事件且无 cold-start 账面）
    /// 时与非活跃会话一样回退 transcript 最近快照——活跃分支早退会吞掉落盘
    /// 快照，导致打开会话后 pill 消失。下次回合结束随 `turn_end` 自然刷新。
    pub async fn context_usage(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<Option<serde_json::Value>, String> {
        if let Some(handle) = self.runtime.run_host.get().and_then(|h| h.handle(id)) {
            let measured = handle.compaction.as_ref().and_then(|c| c.measure());
            if let Some(u) = measured {
                return Ok(Some(serde_json::json!({
                    "used_tokens": u.used_tokens,
                    "max_tokens": u.max_tokens,
                    "used_percent": u.used_percent,
                })));
            }
            // 无基线：落回 transcript 兜底（下方共用路径）。
        }
        let Some(path) = find_session_path(partition, id) else {
            // lazy creation：未落盘会话无 transcript 快照，返回 None（无占用基线）。
            if self.pending_meta(partition, id).is_some() {
                return Ok(None);
            }
            return Err(format!("未知会话: {id}"));
        };
        let items = ava_harness::transcript::read_items(&path).map_err(|e| e.to_string())?;
        // 投影契约 Phase 1：共用兜底路径统一经 ContextUsage 投影折叠（消费方只读
        // 快照），替代散落的反扫直读——折叠语义 = 顺序扫描 result item 的
        // whole-value usage，与活跃路径 measure 与逐事件驱动器结果同源同形；
        // 对外契约形状不变（null 或三元组对象，前端零改动）。冷读无会话头真值：
        // ContextUsage 的 init 不消费 header，占位即可。
        let mut state = ContextUsageProjection::init(&SessionHeader::default());
        for item in &items {
            ContextUsageProjection::apply(&mut state, item);
        }
        Ok(ContextUsageProjection::view(&state).map(|u| {
            serde_json::json!({
                "used_tokens": u.used_tokens,
                "max_tokens": u.max_tokens,
                "used_percent": u.used_percent,
            })
        }))
    }

    /// 读取会话投影基线（Phase 3 ws `projection_baseline` 帧的唯一来源）。
    ///
    /// 活跃会话直接取驱动器快照（与增量折叠同源同水位，后续 delta 水位严格
    /// 衔接）；句柄未激活时回退 transcript 冷读重放（复用驱动器同一折叠路径，
    /// 双投影折叠到当前水位，与 `context_usage` 兜底分支同一先例）。`None` =
    /// lazy creation 未落盘会话（无占用基线，前端走 REST 拉取兜底）。
    pub fn projection_baseline(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<Option<ProjectionSnapshot>, String> {
        if let Some(handle) = self.runtime.run_host.get().and_then(|h| h.handle(id)) {
            let snapshot = handle
                .projection
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .snapshot();
            return Ok(Some(snapshot));
        }
        let Some(path) = find_session_path(partition, id) else {
            if self.pending_meta(partition, id).is_some() {
                return Ok(None);
            }
            return Err(format!("未知会话: {id}"));
        };
        // Phase 4 落盘缓存：水位校验命中即跳过全量 transcript 重放（长会话 WS baseline 加速）。
        if let Some(snapshot) = crate::session_projection::cache::load_valid(&path, id) {
            return Ok(Some(snapshot));
        }
        let items = ava_harness::transcript::read_items(&path).map_err(|e| e.to_string())?;
        let mut driver = SessionProjectionDriver::new(SessionHeader::default());
        driver.replay(&items);
        let snapshot = driver.snapshot();
        // 缓存是加速路径非事实源：写失败仅记日志，不影响 baseline 下发。
        if let Err(e) = crate::session_projection::cache::save(&snapshot, &path, id) {
            tracing::warn!(session = %id, error = %e, "projection cache: 回写失败");
        }
        Ok(Some(snapshot))
    }

    // ============ 模式两轴访问器（持久化 + 状态同步，对齐 dsh plan/mode） ============
    //
    // registry 内存态是运行期权威；transcript notice（kind = "mode_changed"）是
    // 持久层事实源（进程重启后水合）；`SessionEvent::Notice` 是前端同步通道。
    // 两轴的读写统一走本节访问器，禁止旁路直接调 registry（水合会失真）。

    /// 确保 registry 已水合该会话的两轴状态（幂等）。
    ///
    /// registry 缺记录时（进程重启后首次触碰）从 transcript 倒序回放最近一次
    /// `mode_changed` notice；workspace 取自会话 meta（规则存储随 workspace
    /// 加载，与激活装配一致）。无记录 / 读取失败 → 保持缺省（Normal + Auto）。
    /// 供本节访问器与所有 registry 冷创建消费点（rules / plan-file / approval
    /// 回填）调用，防止旁路缺省创建使水合永久失效。
    ///
    /// `pub`：routes 模块位于 bin crate（main.rs 自带 `mod routes`），
    /// `pub(crate)` 跨 crate 边界不可见；与 `session_modes()` 同为对外服务面。
    pub fn ensure_mode_hydrated(&self, partition: &UserPartition, session_id: &str) {
        if self.session_modes.has_state(session_id) {
            return;
        }
        let Some(path) = find_session_path(partition, session_id) else {
            return;
        };
        let Ok(items) = ava_harness::transcript::read_items(&path) else {
            return;
        };
        let Some((workflow, tier)) = crate::sessions::mode_sync::hydrate_from_items(&items) else {
            return;
        };
        let workspace = self
            .load_meta(partition)
            .get(session_id)
            .map(|m| PathBuf::from(&m.workspace_path));
        let state = match &workspace {
            Some(ws) => self.session_modes.state_for_workspace(session_id, ws),
            None => self.session_modes.state_for(session_id),
        };
        state.set_workflow(workflow);
        state.set_tier(tier);
    }

    /// 查询会话审批档位（先水合，进程重启后 GET 不失真）。
    pub fn mode_tier(&self, partition: &UserPartition, session_id: &str) -> ApprovalTier {
        self.ensure_mode_hydrated(partition, session_id);
        self.session_modes.tier_of(session_id)
    }

    /// 查询会话工作流状态（先水合）。
    pub fn mode_workflow(&self, partition: &UserPartition, session_id: &str) -> WorkflowState {
        self.ensure_mode_hydrated(partition, session_id);
        self.session_modes.workflow_of(session_id)
    }

    /// 水合后的会话模式状态（装配路径：引擎侧 plan 门禁随重启恢复）。
    pub(crate) fn mode_state_for_workspace(
        &self,
        partition: &UserPartition,
        session_id: &str,
        workspace_root: &Path,
    ) -> Arc<SessionModeState> {
        self.ensure_mode_hydrated(partition, session_id);
        self.session_modes
            .state_for_workspace(session_id, workspace_root)
    }

    /// 切换会话审批档位并成对记录 mode_changed notice（落盘 + 广播）。
    pub fn set_mode_tier(&self, partition: &UserPartition, session_id: &str, tier: ApprovalTier) {
        self.ensure_mode_hydrated(partition, session_id);
        self.session_modes.set_tier(session_id, tier);
        self.notify_mode_changed(partition, session_id);
    }

    /// 切换会话工作流状态并成对记录 mode_changed notice（落盘 + 广播）。
    pub fn set_mode_workflow(
        &self,
        partition: &UserPartition,
        session_id: &str,
        workflow: WorkflowState,
    ) {
        self.ensure_mode_hydrated(partition, session_id);
        self.session_modes.set_workflow(session_id, workflow);
        self.notify_mode_changed(partition, session_id);
    }

    /// 成对记录 mode_changed notice：活跃句柄优先（transcript 内存单写者），
    /// 空闲会话经 meta workspace load 副本落盘（副本即弃，append-only 文件即
    /// 事实源）；广播对齐 `agent_switched` 先例（无订阅者时静默忽略）。
    fn notify_mode_changed(&self, partition: &UserPartition, session_id: &str) {
        let state = self.session_modes.state_for(session_id);
        match self
            .runtime
            .run_host
            .get()
            .and_then(|h| h.handle(session_id))
        {
            // 活跃：句柄 transcript 单写者，成对逻辑复用 mode_sync 记录器。
            Some(handle) => {
                let broadcast = self.runtime.session_broadcast();
                crate::sessions::mode_sync::record_mode_change(
                    &state,
                    &handle.transcript,
                    &broadcast,
                    session_id,
                );
            }
            None => {
                // 空闲：meta 取 workspace → load 副本追加（副本即弃）。
                let Some(path) = find_session_path(partition, session_id) else {
                    return;
                };
                let Some(ws) = self
                    .load_meta(partition)
                    .get(session_id)
                    .map(|m| PathBuf::from(&m.workspace_path))
                else {
                    return;
                };
                match ava_harness::transcript::Session::load(&path, &ws) {
                    Ok(session) => {
                        let transcript = Arc::new(std::sync::Mutex::new(session));
                        let broadcast = self.runtime.session_broadcast();
                        crate::sessions::mode_sync::record_mode_change(
                            &state,
                            &transcript,
                            &broadcast,
                            session_id,
                        );
                    }
                    Err(e) => tracing::warn!(
                        session = %session_id,
                        error = %e,
                        "session load for mode change notice failed"
                    ),
                }
            }
        }
    }

    /// 切换会话主线程智能体绑定（会话级，持久化到 sessions_meta.json）。
    ///
    /// - `Some(agent_type)`：经广场专家端口校验（未知 → Err）→ 编译系统提示词写入 run 句柄（下回合装配生效）；
    /// - `None`：切回主智能体——清除句柄 agent 提示词（装配回退默认提示词链）；
    /// - 完成后广播 `Notice(agent_switched)`（多端同步 + toast；无订阅者时静默忽略）。
    pub async fn set_agent(
        &self,
        partition: &UserPartition,
        id: &str,
        agent_type: Option<&str>,
    ) -> Result<(), String> {
        let handle = self.get_or_load_handle(partition, id).await?;
        let (binding, agent_name) = match agent_type {
            Some(at) => {
                let def = crate::agents::AgentDef::from_expert(
                    self.expert_store
                        .get(at)
                        .ok_or_else(|| format!("未知智能体: {at}"))?,
                );
                let name = def.agent_name.clone();
                *handle
                    .agent_prompt
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(crate::agents::compile_system_prompt(&def));
                *handle
                    .agent_name
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name.clone());
                (Some(at.to_string()), name)
            }
            None => {
                *handle
                    .agent_prompt
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                *handle
                    .agent_name
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some("Ava".to_string());
                (None, "Ava".to_string())
            }
        };
        // 持久化绑定（不更新 updated_at：切换不应引起会话列表重排）。
        let mut meta = self.load_meta(partition);
        if let Some(m) = meta.get_mut(id) {
            m.agent_type = binding.clone();
        } else if let Some(p) = self
            .runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(id)
            .filter(|p| p.owner.as_deref() == partition.uid())
        {
            // lazy creation：未落盘会话绑定写入进程内登记，随首次发送转正落盘。
            p.meta.agent_type = binding.clone();
        }
        self.save_meta(partition, &meta);
        // 广播切换事件（多端同步 + toast）。
        let payload = serde_json::json!({
            "session_id": id,
            "agent_type": binding,
            "agent_name": agent_name,
            "is_main": agent_type.is_none(),
        });
        if let Some(tx) = self
            .runtime
            .broadcast
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
        {
            let _ = tx.send(SessionEvent::Notice {
                uuid: ava_harness::transcript::next_uuid(),
                kind: "agent_switched".to_string(),
                text: payload.to_string(),
                usage: None,
            });
        }
        Ok(())
    }

    /// 设置会话内模型选择（会话级，持久化到 sessions_meta.json；P1-h）。
    ///
    /// - `Some(model)`：`{provider}:{model_id}` 全量 id，由调用方（路由层）完成
    ///   存在性与 enabled 校验，这里只负责持久化；
    /// - `None`：清除选择（回退全局默认）；
    /// - 不更新 updated_at：选择切换不应引起会话列表重排（与 set_agent 同款语义）。
    pub fn set_model_selection(
        &self,
        partition: &UserPartition,
        id: &str,
        model: Option<&str>,
    ) -> Result<(), String> {
        // 会话必须存在（已落盘或 lazy creation 进程内登记均可）。
        if !self.load_meta(partition).contains_key(id)
            && !self
                .runtime
                .pending_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(id)
        {
            return Err(format!("未知会话: {id}"));
        }
        let selection = model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let mut meta = self.load_meta(partition);
        if let Some(m) = meta.get_mut(id) {
            m.model_selection = selection;
        } else if let Some(p) = self
            .runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(id)
            .filter(|p| p.owner.as_deref() == partition.uid())
        {
            // lazy creation：未落盘会话写入进程内登记，随首次发送转正落盘。
            p.meta.model_selection = selection;
        }
        self.save_meta(partition, &meta);
        Ok(())
    }

    // ---- 元信息持久化（sessions_meta.json） ----

    fn meta_path(&self, partition: &UserPartition) -> PathBuf {
        // 用户分区感知（由传入分区派生，登录/切号后自然跟随）：转正元信息不再跨账号共享。
        partition.root().join("sessions_meta.json")
    }

    /// 归档状态存储（`sessions_archive.json`，独立于 meta 缓存；用户分区感知）。
    fn archive_store(&self, partition: &UserPartition) -> ArchiveStore {
        ArchiveStore::new(partition.root())
    }

    /// 会话是否已归档（运行时门 / 列表过滤共用；一次读盘）。
    pub(crate) fn is_archived(&self, partition: &UserPartition, id: &str) -> bool {
        self.archive_store(partition).load().contains_key(id)
    }

    /// 读取会话元信息表（`sessions_meta.json`）。
    ///
    /// **纯派生缓存**（对齐 dsh「磁盘即真相」）：会话存在性由 transcript 文件
    /// 决定，本表只承载展示层信息。因此解析失败时不再返回空表了事，而是
    /// 从 `projects/**/*.jsonl` 扫描重建——最坏情况只丢标题（降级「新会话」），
    /// 不会丢会话本身。
    ///
    /// 历史事故：`Set-Content -Encoding UTF8` 写入 BOM → 548KB 索引被覆盖为
    /// 1KB，780 个会话从列表消失。重建路径让同类损坏可自愈。
    ///
    /// BOM 单独处理：先剥离 UTF-8 BOM 重试解析（内容本身合法，只是前缀多余），
    /// 成功则**不丢标题**；只有真正损坏才走重建。
    fn load_meta(&self, partition: &UserPartition) -> HashMap<String, SessionMeta> {
        let path = self.meta_path(partition);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 索引缺失：若磁盘上有 transcript 则重建（首次启动 / 索引被删）。
                // 重建结果立即回写派生缓存，保证重建只发生一次——否则启动期
                // 每次 load_meta 都会重复全量扫描 transcript 并各发一条日志
                // （历史噪声：63 个会话 → 启动连发 63 条重建日志）。
                let rebuilt = self.rebuild_meta_from_transcripts(partition);
                if !rebuilt.is_empty() {
                    self.save_meta(partition, &rebuilt);
                }
                return rebuilt;
            }
            Err(e) => {
                tracing::error!(
                    path = %path.display(),
                    error = %e,
                    "sessions_meta 读取失败；本次不改写索引，请检查文件权限"
                );
                return HashMap::new();
            }
        };
        // 先按原样解析；失败且带 UTF-8 BOM 时剥离后重试（BOM 是外部工具写入的
        // 常见污染，内容通常完好，剥离即可无损恢复全部标题）。
        let parsed = serde_json::from_slice::<HashMap<String, SessionMeta>>(&bytes).or_else(|e| {
            let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
            if stripped.len() == bytes.len() {
                return Err(e);
            }
            match serde_json::from_slice::<HashMap<String, SessionMeta>>(stripped) {
                Ok(meta) => {
                    tracing::warn!(
                        path = %path.display(),
                        entries = meta.len(),
                        "sessions_meta 带 UTF-8 BOM，已剥离后成功解析（标题无损）"
                    );
                    Ok(meta)
                }
                Err(_) => Err(e),
            }
        });
        match parsed {
            Ok(meta) => meta,
            Err(e) => {
                tracing::error!(
                    path = %path.display(),
                    error = %e,
                    "sessions_meta 解析失败（截断 / 手工改坏）；\
                     已从 transcript 重建索引（标题降级为「新会话」）"
                );
                self.rebuild_meta_from_transcripts(partition)
            }
        }
    }

    /// 从 transcript 文件扫描重建会话索引（meta 损坏/缺失时的自愈路径）。
    ///
    /// 扫描 `projects/<project-dir>/*.jsonl`，按文件名取 sessionId、按目录名取
    /// workspace_id、按文件 mtime 取 updated_at。标题无法从 transcript 反推
    /// （标题只存在于 meta），统一降级为「新会话」——这是可接受的损失，因为
    /// 会话内容与可续聊性完全保留。workspace_path 经 workspaces 注册表反查
    /// 真实路径（编码目录名不可逆，见 [`crate::workspaces::workspace_path_map`]；
    /// 未注册目录降级为目录名，侧栏将显示编码名）。
    ///
    /// 归档状态不在此重建：它独立存放于 `sessions_archive.json`。
    ///
    /// 目录名以 `_butler` 结尾的会话标记为 butler 类型，否则它们会因
    /// `session_type` 降级为 `chat` 而泄漏到主列表（butler 是悬浮窗专属视图）。
    fn rebuild_meta_from_transcripts(
        &self,
        partition: &UserPartition,
    ) -> HashMap<String, SessionMeta> {
        let mut meta = HashMap::new();
        let projects = partition.projects();
        let Ok(entries) = std::fs::read_dir(&projects) else {
            return meta;
        };
        // workspace_path 反查：编码目录名不可逆（分隔符与路径内 `-` 折叠同字符），
        // 注册表 id=project_dir_for(path) 是精确映射；未注册目录降级为目录名。
        let workspace_paths = crate::workspaces::workspace_path_map(partition);
        for dir in entries.filter_map(std::result::Result::ok) {
            let workspace_id = dir.file_name().to_string_lossy().to_string();
            // butler 常驻会话目录（`_butler` / `*-butler--`）→ 标记 butler 类型，
            // 保持主列表过滤语义（重建不得让内部会话泄漏到用户视图）。
            let session_type = if workspace_id == "_butler" || workspace_id.ends_with("-butler--") {
                crate::butler::BUTLER_SESSION_TYPE
            } else {
                "chat"
            };
            let Ok(files) = std::fs::read_dir(dir.path()) else {
                continue;
            };
            for file in files.filter_map(std::result::Result::ok) {
                let p = file.path();
                if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(id) = p.file_stem().and_then(|s| s.to_str()).map(String::from) else {
                    continue;
                };
                // 同一 sessionId 可能出现在多个项目目录（历史迁移残留）：
                // 保留 mtime 较新的一份，避免列表出现重复条目。
                let updated_at = file_mtime_str(&p);
                if let Some(existing) = meta.get(&id) {
                    if existing.updated_at >= updated_at {
                        continue;
                    }
                }
                meta.insert(
                    id,
                    SessionMeta {
                        title: "新会话".to_string(),
                        workspace_id: workspace_id.clone(),
                        workspace_path: workspace_paths
                            .get(&workspace_id)
                            .cloned()
                            .unwrap_or_else(|| workspace_id.clone()),
                        session_type: session_type.to_string(),
                        updated_at,
                        agent_type: None,
                        model_selection: None,
                        parent_session_id: None,
                    },
                );
            }
        }
        if !meta.is_empty() {
            // 自愈属预期行为（索引缺失/损坏后的正常恢复），非异常事件；
            // 损坏上下文已由 load_meta 的 error 日志区分，此处用 info 级别。
            tracing::info!(rebuilt = meta.len(), "sessions_meta 已从 transcript 重建");
        }
        meta
    }

    /// 单条目自愈（磁盘即真相）：索引文件完好但缺该会话条目（历史损坏恢复
    /// 遗漏 / 转正漏写等），而 JSONL 在本分区存在时，按
    /// [`Self::rebuild_meta_from_transcripts`] 同源语义合成条目并回写缓存。
    /// 列表路径本就扫盘兜底可见，若恢复句柄坚持查索引，发送/订阅等 meta
    /// 驱动路径会对同一会话报「未知会话」。返回合成条目；None = 本分区无该
    /// 会话 transcript，维持「未知会话」语义（含未转正 lazy 会话）。
    fn heal_missing_meta(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Option<SessionMeta> {
        let path = find_session_path(partition, id)?;
        let workspace_id = path
            .parent()
            .and_then(|d| d.file_name().map(|n| n.to_string_lossy().to_string()))
            .unwrap_or_default();
        let session_type = if workspace_id == "_butler" || workspace_id.ends_with("-butler--") {
            crate::butler::BUTLER_SESSION_TYPE.to_string()
        } else {
            "chat".to_string()
        };
        let workspace_paths = crate::workspaces::workspace_path_map(partition);
        let m = SessionMeta {
            title: "新会话".to_string(),
            workspace_id: workspace_id.clone(),
            workspace_path: workspace_paths
                .get(&workspace_id)
                .cloned()
                .unwrap_or(workspace_id),
            session_type,
            updated_at: file_mtime_str(&path),
            agent_type: None,
            model_selection: None,
            parent_session_id: None,
        };
        self.update_meta(partition, id, m.clone());
        tracing::info!(
            session = %id,
            workspace = %m.workspace_id,
            "sessions_meta 缺失条目已从 transcript 自愈补建"
        );
        Some(m)
    }

    /// butler 派发投递（§5.2.2）：向 worker 会话发任务指令，run 打
    /// `RunSource::Delegated` 审计标记。运行中走 steering 插话入队（既有
    /// steer/queue 语义），已结束自动续跑新回合。
    pub async fn send_delegated(
        &self,
        partition: &UserPartition,
        id: &str,
        task: String,
        force: bool,
    ) -> Result<SendOutcome, String> {
        self.send_delegated_with_context(partition, id, task, force, None)
            .await
    }

    /// butler 派发投递（带注入上下文，FR-9.2）：`context` 为委派记忆摘要等
    /// 元消息文本，随 `RunInput.meta_contexts` 进入 worker 运行（is_meta，
    /// 不展示为用户消息）。`send_delegated` 即本方法传 `None` 的薄封装。
    pub async fn send_delegated_with_context(
        &self,
        partition: &UserPartition,
        id: &str,
        task: String,
        force: bool,
        context: Option<String>,
    ) -> Result<SendOutcome, String> {
        self.runtime
            .submit(
                self,
                partition,
                id,
                task,
                /*model*/ None,
                /*reasoning_effort*/ None,
                /*directive*/ None,
                Vec::new(),
                Vec::new(),
                context,
                SubmitLane::Default,
                RunSource::Delegated,
                force,
            )
            .await
    }

    /// 记忆服务访问器（butler 委派记忆注入 FR-9.2 使用；`None` = 未装配）。
    pub fn memory(&self) -> Option<&crate::memory::MemoryService> {
        self.memory.as_ref()
    }

    /// 按会话类型检索既有会话 id（取更新时间最新一条）。butler 单例恢复与
    /// 悬浮窗发现端点等场景使用：该类型被 [`Self::list`] 排除，无法经列表
    /// 接口检索。
    pub fn find_session_id_by_type(
        &self,
        partition: &UserPartition,
        session_type: &str,
    ) -> Option<String> {
        self.load_meta(partition)
            .into_iter()
            .filter(|(_, m)| m.session_type == session_type)
            .max_by(|a, b| a.1.updated_at.cmp(&b.1.updated_at))
            .map(|(id, _)| id)
    }

    /// 全表派发归属快照（`session_id → snapshot`，butler 重启对账 §5.3.1
    /// 消费；一次读盘拿全，避免逐会话查询）。
    pub(crate) fn delegation_map(&self) -> HashMap<String, DelegationSnapshot> {
        // 过渡（P4 下传 Identity）：沿用进程级当前用户解析分区。
        self.load_meta(&self.partition_for_current())
            .into_iter()
            .map(|(id, m)| {
                (
                    id,
                    DelegationSnapshot {
                        parent_session_id: m.parent_session_id,
                        title: m.title,
                        workspace_path: m.workspace_path,
                        updated_at: m.updated_at,
                    },
                )
            })
            .collect()
    }

    /// 会话绑定的工作区路径（会话级存储如 goal.json 的权威解析来源）。
    ///
    /// goal 等 API 必须经此解析而非活跃工作区：用户切换活跃工作区后，活跃工作区
    /// 与会话工作区可能不同，混用会把读写分叉到两份 `goal.json`（续跑计账在
    /// goal 续跑用会话工作区）。会话不存在返回 `None`。
    pub fn session_workspace(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Option<std::path::PathBuf> {
        if let Some(m) = self.load_meta(partition).get(id) {
            return Some(std::path::PathBuf::from(&m.workspace_path));
        }
        // lazy creation：未落盘会话的 workspace 取自进程内登记（goal API 依赖）。
        self.pending_meta(partition, id)
            .map(|m| std::path::PathBuf::from(m.workspace_path))
    }

    /// 写回会话元信息表（`sessions_meta.json`，tmp + rename 原子替换）。
    ///
    /// 本表是**纯派生缓存**，因此不做「条目数骤降」之类的启发式保护——那类
    /// 阈值判断在逐条删除时永远不触发（每次只少 1 条），既拦不住误删又增加
    /// 复杂度。真正的防线在别处：
    /// - 会话存在性由 transcript 决定，本表损坏可 [`Self::rebuild_meta_from_transcripts`]；
    /// - 归档状态独立存放（`sessions_archive.json`），不受本表影响；
    /// - 删除走回收站（`trash/`），不直接抹盘。
    ///
    /// 唯一保留的保护是「磁盘文件不可解析时拒绝写回」：此时写回会把一份
    /// 可能残缺的内存表覆盖到磁盘，而原文件或许还能人工修复。
    fn save_meta(&self, partition: &UserPartition, meta: &HashMap<String, SessionMeta>) {
        let path = self.meta_path(partition);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 写前自检：磁盘文件存在但无法解析时拒绝覆盖（保留人工修复可能）。
        // BOM 不算损坏：剥离后能解析即视为可写（否则 BOM 污染会让索引永久
        // 只读——删除/重命名全部静默失效）。
        match std::fs::read(&path) {
            Ok(bytes) => {
                let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
                if serde_json::from_slice::<HashMap<String, SessionMeta>>(stripped).is_err() {
                    tracing::error!(
                        path = %path.display(),
                        "sessions_meta 解析失败，拒绝写回以避免覆盖可修复的原文件；\
                         下次读取将从 transcript 重建"
                    );
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::error!(
                    path = %path.display(),
                    error = %e,
                    "sessions_meta 读取失败，拒绝写回以避免覆盖全量会话索引"
                );
                return;
            }
        }
        let Ok(bytes) = serde_json::to_vec_pretty(meta) else {
            tracing::error!("sessions_meta 序列化失败");
            return;
        };
        // tmp + rename：写一半崩溃不会留下截断的索引文件。tmp 名带纳秒后缀，
        // 避免并发保存争抢同一临时文件导致 rename 失败误报。
        let tmp = path.with_extension(format!(
            "json.tmp-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            tracing::error!(path = %tmp.display(), error = %e, "sessions_meta 临时文件写入失败");
            return;
        }
        if let Err(e) = std::fs::rename(&tmp, &path) {
            tracing::error!(path = %path.display(), error = %e, "sessions_meta 原子替换失败");
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn update_meta(&self, partition: &UserPartition, id: &str, meta: SessionMeta) {
        let mut all = self.load_meta(partition);
        all.insert(id.to_string(), meta);
        self.save_meta(partition, &all);
    }

    // ---- 未落盘会话登记表（lazy creation，见 SessionMaterialization::OnFirstSend） ----

    /// 读取未落盘会话的登记元信息（clone；仅对与当前登录态一致的登记可见，
    /// 用户级数据隔离——其他账号创建的 lazy 会话按「未知会话」处理）。
    fn pending_meta(&self, partition: &UserPartition, id: &str) -> Option<SessionMeta> {
        self.runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .filter(|p| p.owner.as_deref() == partition.uid())
            .map(|p| p.meta.clone())
    }

    /// 取走未落盘会话的登记元信息（转正：移入 sessions_meta.json 后不再登记）。
    /// 仅取走**归属与传入分区一致**的登记（同锁内校验 + 移除，避免误删他人
    /// 登记）——其他账号创建的 lazy 会话按「未知会话」处理且登记原样保留；
    /// 调用方：run 转正（materialize）与归档转正（archive）。
    fn take_pending_meta(&self, partition: &UserPartition, id: &str) -> Option<SessionMeta> {
        let mut pending = self
            .runtime
            .pending_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !pending
            .get(id)
            .is_some_and(|p| p.owner.as_deref() == partition.uid())
        {
            return None;
        }
        pending.remove(id).map(|p| p.meta)
    }

    /// lazy creation 转正：未落盘会话的登记元信息移入 sessions_meta.json（幂等，
    /// 非 pending 会话为 no-op）。由 `runtime.submit` 在回合成功开跑（Started）
    /// 时调用，对齐 dsh「first append materializes」。
    pub(super) fn materialize_pending_meta(&self, partition: &UserPartition, id: &str) {
        if let Some(pending) = self.take_pending_meta(partition, id) {
            let mut meta = self.load_meta(partition);
            meta.entry(id.to_string()).or_insert(pending);
            self.save_meta(partition, &meta);
        }
    }

    // ---- 运行时门面委托（生命周期操作转发 runtime，见 runtime.rs） ----

    /// 发送一条用户消息并启动回合：统一入口 [`SessionRuntime::submit`]（默认 lane）。
    ///
    /// 忙碌中自动路由排队（交互自动路由 G2）：运行中提交一律走 next-turn 通道
    /// 等待下一轮（轮边界消费）；空闲直接开 run。`force`（设计 §三 Force）：
    /// 忙碌时取消当前回合、本输入暂存待 run 收尾拉起新回合消费
    /// （`SendOutcome::Forced`）。
    #[allow(clippy::too_many_arguments)]
    pub async fn send(
        &self,
        partition: &UserPartition,
        id: &str,
        text: String,
        model: Option<String>,
        reasoning_effort: Option<ava_providers::ReasoningEffort>,
        directive: Option<&str>,
        attachments: Vec<AttachmentInput>,
        mentions: Vec<MentionInput>,
        context: Option<String>,
        force: bool,
    ) -> Result<SendOutcome, String> {
        self.runtime
            .submit(
                self,
                partition,
                id,
                text,
                model,
                reasoning_effort,
                directive,
                attachments,
                mentions,
                context,
                SubmitLane::Default,
                RunSource::User,
                force,
            )
            .await
    }

    /// 中断当前回合（转发 runtime）。
    pub async fn interrupt(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<(), String> {
        self.runtime.interrupt(self, partition, id).await
    }

    /// 恢复后拉起 goal 续跑（转发 runtime）。
    pub async fn resume_goal_continuation(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<bool, String> {
        self.runtime.resume_goal_continuation(self, partition, id).await
    }

    /// 运行中会话清单（转发 runtime）。
    pub async fn running_sessions(&self) -> (Vec<String>, HashMap<String, &'static str>) {
        self.runtime.running_sessions().await
    }

    /// 会话忙碌状态（`"turn"` / `"compacting"`；空闲 `None`；内存读零 IO）。
    /// butler 进度查询（`list_sessions detail=progress`）判活用。
    pub fn is_session_busy(&self, id: &str) -> Option<&'static str> {
        self.runtime
            .busy_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map(|kind| kind.as_str())
    }

    /// 会话未决审批/提问条数（内存读零 IO；与 `GET /approvals` 同源）。
    /// butler 进度查询用。
    pub fn pending_approval_count(&self, id: &str) -> usize {
        self.runtime
            .pending_approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map_or(0, Vec::len)
    }

    /// 登记 A2A 来源徽标（阶段 6 收尾）：A2A 执行器驱动某会话本轮前调用，
    /// 该会话随后的审批请求经广播漏斗带上 `source_agent_id`
    /// （`name(instance_id)`，前端审批卡展示「来自实例 X」）。
    pub fn set_a2a_sender(&self, id: &str, badge: String) {
        self.runtime
            .a2a_senders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_string(), badge);
    }

    /// 清除 A2A 来源徽标（A2A 本轮收束时调用；不影响同会话手动输入轮）。
    pub fn clear_a2a_sender(&self, id: &str) {
        self.runtime
            .a2a_senders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    /// 已加载会话句柄的只读窥视（不触发惰性加载/恢复；`None` = 会话未加载）。
    /// butler 进度查询读插话队列深度用：仅为一个数字不值得触发会话恢复副作用
    /// （运行中会话必有句柄，故实际不缺信息）。
    pub(crate) fn loaded_handle(
        &self,
        id: &str,
    ) -> Option<Arc<crate::session_run::SessionRunHandle>> {
        self.runtime.run_host.get().and_then(|host| host.handle(id))
    }

    /// 系统通知投递（butler A1-4 信件合流 / 后台完成通知插话路径）：以 meta 插话
    /// 入 steering 队列，下一步边界整批注入（多条合并为同一次模型输入），不进
    /// 用户可见对话流、不开启新轮。`journal` 决定是否落 queued journal（方案 §7）：
    /// [`NoticeJournal::Volatile`] 重启后不恢复（信件与 shell 通知，既有语义）；
    /// [`NoticeJournal::Journaled`] 条目随重启 queued journal 重建恢复（worker
    /// 结论通知 busy 排队路径）。仅对已加载会话有效（调用方为运行中/刚撤回插话
    /// 的会话，句柄必在）。
    pub fn notify_session(
        &self,
        id: &str,
        text: &str,
        journal: NoticeJournal,
    ) -> Result<(), String> {
        let handle = self
            .loaded_handle(id)
            .ok_or_else(|| format!("会话 {id} 句柄未加载，无法投递系统通知"))?;
        let Some(queue) = handle.steering.as_ref() else {
            return Err(format!("会话 {id} 无插话队列，无法投递系统通知"));
        };
        let message = crate::steering::PendingMessage::meta_text(text);
        let item_id = match journal {
            NoticeJournal::Volatile => queue.push_steering(message),
            NoticeJournal::Journaled => {
                let item_id = queue.push_steering_journaled(message.clone());
                // journal 落盘：与 start_run busy 分支（follow_up）同约定——
                // push 后 record_queued，重启按 queued journal 重建恢复；消费
                // 时经 `UserMessage::queue_id` 配对 record_injected。
                crate::session_run::queue_journal::record_queued(
                    &handle.bridge(),
                    &item_id,
                    crate::session_run::queue_journal::QueueChannel::Steering,
                    &message,
                );
                item_id
            }
        };
        tracing::debug!(session = %id, %item_id, ?journal, "系统通知已入插话队列");
        Ok(())
    }

    /// 后台唤醒计数 +1（方案 §6：投递层 `DeliverOutcome::Woke` 按投递结果计数）。
    pub(crate) fn record_wake(&self, session_id: &str) {
        let mut map = self
            .consecutive_wake_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *map.entry(session_id.to_string()).or_insert(0) += 1;
    }

    /// 唤醒预算是否耗尽：预算启用且连续 wake 计数已达上限（方案 §6，settle 改
    /// 走插话合并）；未启用（缺省 `None`）恒为 false——每条空闲 settle 都唤醒
    /// 开轮（对齐 dsh unset 默认）。
    pub(crate) fn wake_budget_exhausted(&self, session_id: &str) -> bool {
        let Some(max) = self.max_consecutive_wakes else {
            return false;
        };
        let map = self
            .consecutive_wake_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(session_id).copied().unwrap_or(0) >= max
    }

    /// 清零唤醒计数：用户输入拉起 run（`RunSource::User`）或句柄清理连带删
    /// （方案 §6，其余来源不重置）。
    pub(crate) fn reset_wake_budget(&self, session_id: &str) {
        self.consecutive_wake_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// 手动压缩当前会话上下文（转发 runtime）。
    pub async fn compact(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<(), String> {
        self.runtime.compact(self, partition, id).await
    }

    /// 重试末轮（末轮以可重试错误收尾时；转发 runtime）。
    pub async fn retry(
        &self,
        partition: &UserPartition,
        id: &str,
        model: Option<String>,
        reasoning_effort: Option<ava_providers::ReasoningEffort>,
    ) -> Result<(), String> {
        self.runtime
            .retry(self, partition, id, model, reasoning_effort)
            .await
    }

    /// 撤回尚未注入的插话（转发 runtime）。
    pub async fn cancel_steering(
        &self,
        partition: &UserPartition,
        id: &str,
        item_id: &str,
    ) -> Result<bool, String> {
        self.runtime.cancel_steering(self, partition, id, item_id).await
    }

    /// 编辑尚未注入的插话（转发 runtime）。
    pub async fn edit_steering(
        &self,
        partition: &UserPartition,
        id: &str,
        item_id: &str,
        text: String,
    ) -> Result<bool, String> {
        self.runtime
            .edit_steering(self, partition, id, item_id, text)
            .await
    }

    /// 提升排队消息为插话（follow_up → steering，转发 runtime）。
    pub async fn promote_steering(
        &self,
        partition: &UserPartition,
        id: &str,
        item_id: &str,
    ) -> Result<bool, String> {
        self.runtime.promote_steering(self, partition, id, item_id).await
    }

    /// 同步执行一轮并等待完成（转发 runtime）。
    pub async fn run_and_wait(
        &self,
        partition: &UserPartition,
        id: &str,
        text: String,
    ) -> Result<String, String> {
        self.runtime.run_and_wait(self, partition, id, text).await
    }

    /// 订阅会话事件广播（转发 runtime）。
    pub async fn subscribe(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<broadcast::Receiver<SessionEvent>, String> {
        self.runtime.subscribe(self, partition, id).await
    }

    /// 订阅会话浏览器命令广播（转发 runtime）。
    pub async fn subscribe_browser(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<broadcast::Receiver<BrowserDispatch>, String> {
        self.runtime.subscribe_browser(self, partition, id).await
    }

    /// 向某会话广播浏览器命令下发帧（转发 runtime）。
    pub async fn dispatch_browser(&self, id: &str, dispatch: BrowserDispatch) -> bool {
        self.runtime.dispatch_browser(id, dispatch).await
    }

    /// 向所有会话广播 goal 状态变更（转发 runtime）。
    pub async fn broadcast_goal(&self, goal_json: String) {
        self.runtime.broadcast_goal(goal_json).await;
    }

    /// 向所有活跃会话广播浏览器命令下发帧（转发 runtime）。
    pub async fn dispatch_browser_all(&self, dispatch: BrowserDispatch) -> bool {
        self.runtime.dispatch_browser_all(dispatch).await
    }

    /// 订阅全局浏览器命令广播（转发 runtime）。
    pub fn subscribe_global_browser(&self) -> broadcast::Receiver<BrowserDispatch> {
        self.runtime.subscribe_global_browser()
    }
}

#[cfg(test)]
pub(crate) mod tests;
