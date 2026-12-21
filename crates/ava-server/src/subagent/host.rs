//! `SubAgentHost` 的 server 实现（M9a，设计 §4.1；S1 起经
//! `ava_harness::agent_runtime::AgentRuntime` 门面执行，演进方案
//! `docs/ava-harness/design/agent-facade-evolution-plan.md`）。
//!
//! 子 run = 「宿主装配（模型解析 / 工具面 / 提示词 / 压缩管线 / 事件链材料）+
//! [`AgentRuntime::run`]」。主流程：深度/并发配额 → catalog 分派 → 身份锁 →
//! sidechain 落盘 → worktree 隔离 → 装配 → 权限桥/plan 门禁 → 压缩 → resume
//! 水合 → 门面运行 → 结果汇总。五项宿主增强（配额/身份锁/审批桥/plan 门禁/
//! worktree 隔离）保留在宿主；正文提取/用量累计/进度节流等聚合口径由门面
//! `sink_chain` 统一（与设计的偏差见设计 §6 偏差记录）。

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ava_harness::agent_runtime::{
    AgentDeps, AgentInput, AgentRuntime, ProgressCallback, ProgressHook, ProviderResolver,
    ResolvedModel,
};
use ava_harness::agents::{
    AgentCatalog, AgentRegistry, SubAgentHost, SubAgentOptions, SubAgentPermission,
    SubAgentProgressFn, SubAgentResult,
};
use ava_harness::hooks::{BeforeToolCall, LoopHooks, RequestOverride, RequestPreparation};
use ava_harness::tools::{ApprovalOutcome, Approver, PermissionRequest, ToolMetadata};
use ava_harness::transcript::TranscriptBlock;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::assembly::{self, basic_convert_to_llm, AssemblyDeps};
use crate::bridges::approval::{ApprovalBridge, ApprovalEmitter};
use crate::bridges::history::{active_chain, items_to_agent_messages};
use crate::bridges::transcript::TranscriptBridge;
use crate::providers::router::ProviderRouter;
use crate::sessions::{SessionModeState, SessionPermissionEngine};
use ava_harness::compaction::{
    estimate_overhead, persist_to_transcript, CompactionConfig, CompactionEmitter, CompactionEvent,
    CompactionState, CompactionStrategy, PersistFn, PersistedCompaction, ProviderSummarizer,
};

use super::assemble::{subagent_system_prompt, SubagentToolSource};
use super::gate;

/// 父会话审批组件快照（`SubAgentPermission::Inherit` 桥的复用源，设计 §4.3）。
///
/// 子 run 据此构造共享判定层/审批器/取消令牌的子级 [`ApprovalBridge`]，审批
/// 请求带 `source_agent_id = subagent:{agent_id}` 来源徽标后走父级 WS 通道。
#[derive(Clone)]
pub struct ParentApproval {
    /// 父会话模式状态（判定层共享同一 Arc，mode/rules 实时读数）。
    pub mode: Arc<SessionModeState>,
    /// 工具元数据侧表（`tool_name → metadata`；子工具面 ⊆ 主装配面，直接复用）。
    /// 共享槽（M10c-3）：`SessionRunHost::start_run` 每次装配后刷新，MCP 动态
    /// 工具面随 run 更新，父级审批与主审批桥读同一份。
    pub metadata: Arc<std::sync::Mutex<HashMap<String, ToolMetadata>>>,
    /// 父级审批器（生产 = `WsApprover`）。
    pub approver: Arc<dyn Approver>,
    /// 父级审批请求下发通道（WS 广播）。
    pub emit: ApprovalEmitter,
    /// 后台子代理审批超时（P2-3 deny-after-timeout）：`Some` 时审批等待超过
    /// 时限自动拒绝（拒绝理由对模型可见），避免无人值守场景无限挂起；
    /// `None` = 跟随主会话行为（无限等待）。来源：`AVA_SUBAGENT_APPROVAL_TIMEOUT_SECS`。
    pub approval_timeout: Option<Duration>,
}

/// 子 Agent 宿主：装配驱动版（宿主装配 + AgentRuntime 门面单次运行）。
pub struct SubAgentHostImpl {
    /// 装配依赖快照（router/mcp/plugins/extra_tools 等，与主装配同源）。
    deps: AssemblyDeps,
    /// 归一化工作区根（子 run 的 cwd 与落盘指纹来源）。
    workspace_path: PathBuf,
    /// 会话默认模型（`provider:model`）。
    model: String,
    /// 智能体目录（按 agent_type 分派提示词/工具白名单/轮数）。
    catalog: Option<Arc<AgentCatalog>>,
    /// 智能体注册中心（并发/深度配额；M9b 与编排工具共享同一实例）。
    registry: Option<Arc<AgentRegistry>>,
    /// 当前 spawn 深度（根为 0）。
    spawn_depth: u32,
    /// sidechain 落盘目录（`<data_dir>/projects/<dir>/subagents/`）；`None` 不落盘。
    store_dir: Option<PathBuf>,
    /// 主会话 id（身份作用域键来源：named sidechain 文件按 `<前 8 位>-<identity>`
    /// 隔离）；`None` = workflow/cli 等无主会话场景（作用域退化为 `wf`）。
    main_session_id: Option<String>,
    /// per-identity 串行锁表（同身份 run 交错写同一 named sidechain 防护，
    /// R2.5）。Map 本体短临界区仅 insert-or-get；锁本体跨 await 持有，
    /// 用 tokio Mutex 保证 run future 的 `Send`。
    named_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// 父会话审批组件（Inherit 桥来源；`None` 时子代理无审批通道）。
    parent: Option<ParentApproval>,
    /// plan 门禁探针（父会话 plan 模式是否激活）。
    plan_gate: Option<gate::PlanGateProbe>,
    /// 兜底进度转发器（`run` 显式传入的 `on_progress` 优先）。
    progress: Option<ProgressCallback>,
    /// 宿主级取消令牌（`opts.cancel` 未注入父令牌时的回退；子 run 经
    /// `child_token()` 级联）。
    cancel: CancellationToken,
    /// worktree 管理器（P2-2）：`Some` 时支持 `isolation: "worktree"` 建树；
    /// `None` = 非 git 工作区（请求隔离时硬失败）。
    worktree_manager: Option<Arc<ava_worktree::WorktreeManager>>,
    /// LLM 流端口覆盖（生产从 resolved provider 构造；测试/嵌入直注）。
    llm: Option<Arc<dyn ava_harness::LlmStream>>,
}

impl SubAgentHostImpl {
    pub fn new(deps: AssemblyDeps, workspace_path: PathBuf, model: impl Into<String>) -> Self {
        // 配额（P1-5）：从装配依赖读取（env 覆盖已在上游解析），默认 8/3。
        let limits = deps.subagent_limits;
        Self {
            deps,
            workspace_path: ava_harness::transcript::canonical_workspace_root(&workspace_path),
            model: model.into(),
            catalog: None,
            registry: Some(Arc::new(AgentRegistry::new().with_limits(
                Some(limits.max_concurrent),
                Some(limits.max_spawn_depth),
            ))),
            spawn_depth: 0,
            store_dir: None,
            main_session_id: None,
            named_locks: Mutex::new(HashMap::new()),
            parent: None,
            plan_gate: None,
            progress: None,
            cancel: CancellationToken::new(),
            worktree_manager: None,
            llm: None,
        }
    }

    /// 附带智能体目录（agent_type 分派）。
    pub fn with_catalog(mut self, catalog: Arc<AgentCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// 覆盖智能体注册中心（M9b 与编排工具共享实例时注入）。
    pub fn with_registry(mut self, registry: Arc<AgentRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    /// 设置 spawn 深度（嵌套子代理时递增）。
    pub fn with_spawn_depth(mut self, depth: u32) -> Self {
        self.spawn_depth = depth;
        self
    }

    /// 附带 sidechain 落盘目录（`<dir>/subagents/{agent_id}.jsonl`）。
    pub fn with_store_dir(mut self, store_dir: PathBuf) -> Self {
        self.store_dir = Some(store_dir);
        self
    }

    /// 注入主会话 id（身份作用域：named sidechain 文件按 `<id 前 8 位>-<identity>`
    /// 隔离，R2.2 主会话级作用域）。
    pub fn with_main_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.main_session_id = Some(session_id.into());
        self
    }

    /// 注入父会话审批组件（Inherit 桥来源）。
    pub fn with_parent_approval(mut self, parent: ParentApproval) -> Self {
        self.parent = Some(parent);
        self
    }

    /// 注入 plan 门禁探针：激活时子代理强制只读（即使 `Trusted`，设计 §4.4）。
    pub fn with_plan_gate(mut self, probe: gate::PlanGateProbe) -> Self {
        self.plan_gate = Some(probe);
        self
    }

    /// 附带兜底进度转发器。
    pub fn with_progress(mut self, progress: SubAgentProgressFn) -> Self {
        self.progress = Some(Arc::from(progress));
        self
    }

    /// 注入宿主级取消令牌（回退令牌：会话场景由工具层经 `SubAgentOptions::cancel`
    /// 注入父 run 令牌，此处供 workflow/cli 等无父会话调用方使用）。
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// 注入 worktree 管理器（P2-2：`isolation: "worktree"` 建树来源）。
    pub fn with_worktree_manager(mut self, manager: Arc<ava_worktree::WorktreeManager>) -> Self {
        self.worktree_manager = Some(manager);
        self
    }

    /// 注入 LLM 流端口（生产从 resolved provider 构造；测试/嵌入场景直注）。
    pub fn with_llm(mut self, llm: Arc<dyn ava_harness::LlmStream>) -> Self {
        self.llm = Some(llm);
        self
    }

    /// sidechain 落盘目录：主会话 transcript 同级 `subagents/` 子目录
    /// （`<data_dir>/projects/<project-dir>/subagents/`；SessionStore 仅扫顶层
    /// `*.jsonl`，子目录不污染会话列表）。
    pub fn subagents_dir(&self) -> Option<PathBuf> {
        self.store_dir.as_ref().map(|dir| dir.join("subagents"))
    }

    /// 宿主实现主流程（设计 §4.1 八步）。
    #[tracing::instrument(
        name = "invoke_agent",
        skip_all,
        fields(
            agent.type = %opts.agent_type.clone().unwrap_or_else(|| "general-purpose".into()),
            input = %prompt.chars().take(200).collect::<String>(),
            outcome = tracing::field::Empty,
            tool_count = tracing::field::Empty,
            input_tokens = tracing::field::Empty,
            output_tokens = tracing::field::Empty,
            cost_usd = tracing::field::Empty,
        )
    )]
    async fn run_inner(
        &self,
        prompt: &str,
        opts: SubAgentOptions,
        on_progress: Option<SubAgentProgressFn>,
    ) -> Result<SubAgentResult, String> {
        let agent_type = opts
            .agent_type
            .clone()
            .unwrap_or_else(|| "general-purpose".into());

        // 1. 深度/并发配额（RAII 占位，返回时自动释放；对齐 Codex SpawnReservation）。
        let _reservation = match &self.registry {
            Some(registry) => {
                if registry.exceeds_spawn_depth_limit(self.spawn_depth) {
                    return Err("subagent spawn depth limit reached".into());
                }
                Some(registry.reserve_spawn_slot().map_err(|e| e.to_string())?)
            }
            None => None,
        };

        // 2. catalog 分派：未知类型硬失败并列出可用类型（对齐 claude-code Agent 工具）。
        let def = match &self.catalog {
            Some(catalog) => {
                let def = catalog.get(&agent_type).ok_or_else(|| {
                    let available = catalog
                        .list()
                        .iter()
                        .map(|d| d.agent_type.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("unknown subagent type `{agent_type}` (available: {available})")
                })?;
                Some(def.clone())
            }
            None => None,
        };
        // 有效模型：opts.model > def.model > 宿主默认。
        let model = opts
            .model
            .clone()
            .or_else(|| def.as_ref().and_then(|d| d.model.clone()))
            .unwrap_or_else(|| self.model.clone());

        // 2.5 身份解析（R2.2）：opts.agent_key > 自定义定义的 agent_type > 无身份（fresh）。
        //     内置通用类型（general-purpose / explore / worker 等）**不**作身份键——
        //     无显式 agent_key 的临时委派必须 fresh：并行委派各自独立 sidechain
        //     （agent_id 互异，progress/done 才能精确归位），且 sidechain 不跨 run
        //     复用（对齐设计「临时 worker 无显式 key 不复用，零回归」）。身份复用
        //     仅面向显式 agent_key 与自定义（User/Project）命名专家；专家委派路径
        //     （DelegateToExpert）始终显式传 agent_key，不受此处影响。
        //     resume 归并：opts.resume_history > def.resume_history（默认 false）。
        //     有身份的 run 经 per-identity 锁串行（R2.5，防交错写同一 named
        //     sidechain），max_concurrent 配额语义不变。
        let identity = opts.agent_key.clone().or_else(|| {
            def.as_ref().and_then(|d| match d.source {
                ava_harness::agents::AgentSource::BuiltIn => None,
                ava_harness::agents::AgentSource::User
                | ava_harness::agents::AgentSource::Project => Some(d.agent_type.clone()),
            })
        });
        let resume =
            opts.resume_history || def.as_ref().and_then(|d| d.resume_history).unwrap_or(false);
        // 锁句柄先落绑定再 lock（guard 借用 Arc 内部 Mutex，须与 guard 同生命周期）。
        let identity_lock = identity.as_ref().map(|id| self.named_lock(id));
        let _identity_guard = match identity_lock.as_ref() {
            Some(lock) => Some(lock.lock().await),
            None => None,
        };

        // 3. sidechain 建档：有身份 → `named-<scope>-<identity>.jsonl` 固定 id
        //    （open_or_start 幂等续写，同身份跨 run 复用同一 JSONL）；无身份 →
        //    一次性随机 id（现状）。agent_id = sidechain session_id（未落盘用
        //    一次性 id），供子装配的 todo 隔离与进度事件贯穿（设计 §5）。
        let sidechain = match &identity {
            Some(id) => self.named_sidechain_session(id),
            None => self.sidechain_session(),
        };
        let agent_id = sidechain
            .as_ref()
            .map(|s| s.session_id.clone())
            .unwrap_or_else(|| format!("{agent_type}-{}", nanos()));
        // 共享会话句柄（R2.4 修正）：sink / persist / result 记录共用同一
        // `Arc<Mutex<Session>>`——各处独立 clone 会令 last_uuid 分叉，落盘条目
        // parent 断链（result/notice 成孤儿），读侧 active_chain 回溯即丢历史。
        let sidechain_shared = sidechain.as_ref().map(|s| Arc::new(Mutex::new(s.clone())));

        // 3.5 worktree 隔离（P2-2）：`opts.isolation` > `def.isolation` > 不隔离。
        //     请求而未配置 manager 时硬失败（显式意图不被静默降级——静默降级会
        //     造成并行写冲突）。建树失败同样硬失败。
        let isolation = opts
            .isolation
            .clone()
            .or_else(|| def.as_ref().and_then(|d| d.isolation.clone()));
        let worktree = match isolation.as_deref() {
            Some("worktree") => match &self.worktree_manager {
                Some(manager) => match manager.create_for_agent(&agent_id).await {
                    Ok(s) => Some(s),
                    Err(e) => {
                        record_sidechain_result(&sidechain_shared, "error");
                        return Err(format!("worktree isolation failed: {e}"));
                    }
                },
                None => {
                    record_sidechain_result(&sidechain_shared, "error");
                    return Err(
                        "worktree isolation requested but workspace is not a git repository (or manager not configured)"
                            .into(),
                    );
                }
            },
            _ => None,
        };

        // 4. 子装配（共享 provider/convert/工具基建；空历史；工具面白名单收口）。
        //    worktree 隔离时 cwd / environment 分节 / 工具工作目录指向树根；
        //    sidechain store_dir / 审批 / 进度链路不变（挂主会话项目目录）。
        let run_cwd = worktree
            .as_ref()
            .map(|s| s.worktree_path.clone())
            .unwrap_or_else(|| self.workspace_path.clone());
        // 4. 装配（门面端口 + 提示词）：有效模型经 [`RouterResolver`]（门面
        //    `ProviderResolver` 端口）解析；工具面经 [`SubagentToolSource`] 构造期
        //    收口（内置 + 共享 + 视觉门控，白名单门控在构造期完成，见 assemble.rs）；
        //    system prompt = opts/def + 最小 environment 分节 + 汇报要求。压缩管线
        //    预装配需 server 侧完整解析产物（provider 实例 / capabilities），故
        //    再经 `assembly::provider::resolve` 取 `ResolvedProvider`（与门面解析
        //    同一 router/默认模型，双解析成本可忽略）。
        let resolver = RouterResolver {
            router: Arc::clone(&self.deps.router),
            default_model: self.deps.default_model.clone(),
            partition_key: crate::providers::router::ProviderRouter::partition_key(
                &self.deps.partition,
            ),
        };
        let resolved = match resolver.resolve(Some(&model)) {
            Ok(r) => r,
            Err(e) => {
                record_sidechain_result(&sidechain_shared, "error");
                return Err(e);
            }
        };
        let resolved_provider = match assembly::provider::resolve(
            &self.deps.router,
            Some(&crate::providers::router::ProviderRouter::partition_key(
                &self.deps.partition,
            )),
            &self.deps.default_model,
            Some(&model),
        ) {
            Ok(r) => r,
            Err(e) => {
                record_sidechain_result(&sidechain_shared, "error");
                return Err(e);
            }
        };
        // 沙箱执行模式动态源：父会话档位联动（`Full` 档「完全放行」→ 子代理
        // shell 直通执行），与子级审批桥共享父会话档位状态。
        let exec_mode_source: Option<Arc<dyn ava_toolkit::ExecModeSource>> =
            self.parent.as_ref().map(|parent| {
                Arc::new(crate::sessions::TierExecModeSource::new(
                    Arc::clone(&parent.mode),
                    ava_toolkit::sandbox::sandbox_exec_mode(),
                )) as Arc<dyn ava_toolkit::ExecModeSource>
            });
        let tool_source = match SubagentToolSource::build(
            &self.deps,
            &run_cwd,
            &agent_id,
            &model,
            def.as_ref(),
            &resolved_provider,
            exec_mode_source,
        )
        .await
        {
            Ok(t) => t,
            Err(e) => {
                record_sidechain_result(&sidechain_shared, "error");
                return Err(e);
            }
        };
        let system_prompt = match subagent_system_prompt(&opts, def.as_ref(), &run_cwd, &model) {
            Ok(p) => p,
            Err(e) => {
                record_sidechain_result(&sidechain_shared, "error");
                return Err(e);
            }
        };
        // LLM 流端口覆盖：测试/嵌入直注优先，否则用门面解析产物的流。
        let resolved = if let Some(llm) = self.llm.clone() {
            ResolvedModel { llm, ..resolved }
        } else {
            resolved
        };

        // 5. 取消与权限：子 run 级联取消令牌（父 run 令牌经 opts 注入优先，回退
        //    宿主级令牌），会话停止沿令牌树传播中止子 run；plan 门禁（激活时强制
        //    只读，即使 Trusted）+ Inherit 审批桥，先门禁后审批串联（设计 §4.4），
        //    装配进门面 hooks。
        let cancel = opts
            .cancel
            .clone()
            .unwrap_or_else(|| self.cancel.clone())
            .child_token();
        let mut hooks = LoopHooks::new(basic_convert_to_llm());
        hooks.before_tool_call =
            self.before_tool_call(&opts, &agent_id, &cancel, &sidechain_shared);

        // 5.5 压缩装配（R1）：与主会话同源 `CompactionStrategy` 三级管线，per-run
        //     实例（内存态不跨 run 共享，恢复态经 restore_state 注入——见步骤 7）。
        //     summarizer 复用 `resolved_provider`（阈值/窗口按有效模型能力表派生，
        //     与主会话缺省口径一致）；persist = sidechain transcript notice（无会话
        //     广播通道，emit 降级 tracing，UI 转发列为 P3）；无 sidechain 时落盘
        //     no-op（压缩仍生效，边界仅存活于本 run 内存态）。装配完成后以 system
        //     prompt + 工具 schema 估算刷新 overhead（同主会话 M10c-3 口径）。
        //     strategy 句柄供步骤 7 的 resume 边界恢复复用。
        let tools_bytes: usize = tool_source
            .tools()
            .iter()
            .map(|t| serde_json::to_string(&t.definition()).map_or(0, |s| s.len()))
            .sum();
        let persist: PersistFn = match &sidechain_shared {
            Some(shared) => persist_to_transcript(Arc::clone(shared)),
            None => Arc::new(|_| String::new()),
        };
        let strategy = Arc::new(CompactionStrategy::new(
            CompactionConfig {
                model: resolved_provider.bare_model.clone(),
                ..CompactionConfig::default()
            },
            Arc::new(ProviderSummarizer::new(
                Arc::clone(&resolved_provider.provider),
                resolved_provider.bare_model.clone(),
            )),
            cancel.clone(),
            compaction_tracing_emit(&agent_id),
            persist,
            0,
            self.workspace_path.clone(),
            None,
            ava_harness::compaction::static_resolver(),
        ));
        strategy.set_overhead_tokens(estimate_overhead(&system_prompt, tools_bytes));
        // 窗口契约种子（B）：子代理 per-run 解析（显式配置 > 静态表 > 默认），
        // 与主会话同源口径；Default 来源 tracing warn 留痕（无会话广播通道，
        // 前端可见告警为主会话装配面职责，子代理不重复登记）。
        {
            let explicit = resolved_provider
                .capabilities
                .as_ref()
                .and_then(|c| c.context_window_input)
                .filter(|w| *w > 0);
            let resolution =
                crate::window_contract::resolve_window(&resolved_provider.bare_model, explicit);
            strategy.set_window_resolution(&resolved_provider.bare_model, resolution);
            if resolution.source == crate::window_contract::WindowSource::Default {
                tracing::warn!(
                    agent = %agent_id,
                    model = %resolved_provider.bare_model,
                    window = resolution.window,
                    "子代理模型窗口未经显式配置且静态能力表未命中，按默认值兜底"
                );
            }
        }
        // 请求上下文快照（影子请求前缀）经 prepare_request 钩子每请求刷新
        // （KV cache 前缀复用，同主会话口径；H3 请求边界收拢）。
        {
            let strategy_hook = Arc::clone(&strategy);
            hooks.prepare_request = Some(Arc::new(move |preparation: RequestPreparation| {
                let strategy_hook = Arc::clone(&strategy_hook);
                Box::pin(async move {
                    strategy_hook.set_request_context(
                        preparation.system_prompt,
                        preparation.tool_definitions,
                    );
                    None
                }) as BoxFuture<'static, Option<RequestOverride>>
            }));
        }
        hooks.transform_context = Some(strategy.hook());

        // 6. 进度回调 + sidechain 写桥：门面 `sink_chain` 统一聚合（正文提取/用量
        //    累计/节流），transcript 桥作为链首额外汇。
        let transcript_sink = sidechain_shared
            .as_ref()
            .map(|shared| TranscriptBridge::shared(Arc::clone(shared), None).sink());
        let progress_cb: Option<ProgressCallback> =
            on_progress.map(Arc::from).or_else(|| self.progress.clone());
        let progress = progress_cb.map(|callback| ProgressHook {
            agent_id: agent_id.clone(),
            agent_type: agent_type.clone(),
            callback,
        });

        // 7. 子 run（AgentRuntime 门面）：单条 prompt 启动（隔离上下文，仅回收
        //    输出）；resume 时先水合同身份 sidechain 历史（R2.4，不从空历史启动
        //    ——open_or_start 载入的 `s.items` 已在内存，直接活跃链水合，不重复
        //    读盘）。门面负责上下文/配置装配、事件链与结果聚合。
        let mut history = Vec::new();
        if resume {
            if let Some(s) = &sidechain {
                if !s.items.is_empty() {
                    let h = items_to_agent_messages(&active_chain(&s.items));
                    if !h.is_empty() {
                        // 边界恢复（R2.4）：末条 compacted notice → payload →
                        // 指纹校验 → restore_state；校验失败或无 payload 保守
                        // 回退全史（宁可多耗 token 不可丢上下文，同主会话 M10c
                        // 恢复口径）。恢复后即使未超阈值，本轮请求视图也立即
                        // 生效（transform 先 build_view 再门控）。
                        let payload = s
                            .items
                            .iter()
                            .rev()
                            .find(|item| {
                                item.item_type == "notice"
                                    && item.subtype.as_deref() == Some("compacted")
                            })
                            .and_then(|item| item.message.as_ref())
                            .and_then(|m| m.content.first())
                            .and_then(|b| match b {
                                TranscriptBlock::Text { text } => Some(text.clone()),
                                _ => None,
                            })
                            .and_then(|text| {
                                serde_json::from_str::<PersistedCompaction>(&text).ok()
                            });
                        if let Some(payload) = payload {
                            match CompactionState::from_persisted(&payload, &h) {
                                Some(state) => {
                                    tracing::info!(
                                        agent_id = %agent_id,
                                        boundary = payload.boundary,
                                        "子代理 resume：恢复压缩边界"
                                    );
                                    strategy.restore_state(state);
                                }
                                None => {
                                    tracing::warn!(
                                        agent_id = %agent_id,
                                        "子代理 resume：压缩边界指纹校验失败，保守回退全史"
                                    );
                                }
                            }
                        }
                        history.extend(h);
                    }
                }
            }
        }
        let mut runtime = AgentRuntime::new(AgentDeps {
            provider: Arc::new(resolver),
            tools: Some(Arc::new(tool_source)),
        });
        if let Some(d) = &def {
            runtime = runtime.with_definition(d.clone());
        }
        let out = runtime
            .run(AgentInput {
                prompt: prompt.to_string(),
                opening: Vec::new(),
                resume: false,
                tools: None,
                history,
                system_prompt: Some(system_prompt),
                model: Some(model.clone()),
                max_tokens: opts.max_tokens,
                max_turns: opts
                    .max_turns
                    .or_else(|| def.as_ref().and_then(|d| d.max_turns)),
                config_overrides: None,
                structured_output: opts.structured_output,
                hooks,
                cancel: cancel.clone(),
                sinks: transcript_sink.into_iter().collect(),
                progress,
                resolved: Some(resolved),
            })
            .await;
        let out = match out {
            Ok(out) => out,
            Err(e) => {
                record_sidechain_result(
                    &sidechain_shared,
                    if cancel.is_cancelled() {
                        "interrupted"
                    } else {
                        "error"
                    },
                );
                return Err(e.to_string());
            }
        };

        // 8. 结果汇总：structured 已由门面提取 + 用量/工具计数（kind = ok/dead）。
        let mut text = out.output;
        let tool_count = out.tool_count;
        let input_tokens = out.input_tokens;
        let output_tokens = out.output_tokens;
        let structured = out.structured;
        let kind: String = if text.trim().is_empty() {
            "dead".into()
        } else {
            "ok".into()
        };
        // sidechain 终态 result item（每 run 一条）：取消 > 正常完成（kind 仅区分产出有无）。
        record_sidechain_result(
            &sidechain_shared,
            if cancel.is_cancelled() {
                "interrupted"
            } else {
                "completed"
            },
        );

        // 8.5 worktree 结果语义（P2-2，变更检测三分支）：有变更 → 保留并回填
        // `worktree_path` + output 合并提示；无变更 → 自动清理（discard 无风险）；
        // 检测失败 → 保守保留（宁可多留不可丢工作）。structured 提取先于提示
        // 追加，避免提示文本混入提取输入。
        let worktree_path = match &worktree {
            Some(session) => {
                // None = git 状态不可确认 → usize::MAX 走保守保留分支。
                let dirty = ava_worktree::git::status_porcelain(&session.worktree_path)
                    .await
                    .unwrap_or(usize::MAX);
                let head = ava_worktree::git::head_sha(&session.worktree_path).await;
                let has_changes = dirty == usize::MAX
                    || dirty > 0
                    || head.as_deref() != session.original_head_commit.as_deref();
                if has_changes {
                    let path = session.worktree_path.display().to_string();
                    let branch = session.worktree_branch.clone().unwrap_or_default();
                    text.push_str(&format!(
                        "\n\n[worktree] 变更已保留在 {path}（分支 {branch}），请检视后合并回主工作区"
                    ));
                    Some(path)
                } else if let Some(manager) = &self.worktree_manager {
                    let _ = manager.remove(session, true).await;
                    None
                } else {
                    None
                }
            }
            None => None,
        };

        // 花费回传（P1-2）：按有效模型查单价折算；无定价数据时保持 0.0。
        let cost_usd = super::pricing::cost_usd_for(
            &self
                .deps
                .router
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            &model,
            input_tokens,
            output_tokens,
        );
        // 可观测性（P2-4）：span 记录结果用量（outcome = ok/dead + 用量/成本）。
        let span = tracing::Span::current();
        span.record("outcome", kind.as_str());
        span.record("tool_count", tool_count);
        span.record("input_tokens", input_tokens);
        span.record("output_tokens", output_tokens);
        span.record("cost_usd", cost_usd);
        Ok(SubAgentResult {
            kind,
            agent_id: Some(agent_id),
            output: text,
            structured,
            model: opts.model,
            token_count: (input_tokens + output_tokens).min(u32::MAX as u64) as u32,
            tool_count,
            input_tokens: input_tokens.min(u32::MAX as u64) as u32,
            output_tokens: output_tokens.min(u32::MAX as u64) as u32,
            cost_usd,
            worktree_path,
        })
    }

    /// sidechain 会话建档：`<subagents_dir>/{session_id}.jsonl`；失败降级不落盘
    /// （容忍建档失败，不阻断子 run）。
    fn sidechain_session(&self) -> Option<ava_harness::transcript::Session> {
        let dir = self.subagents_dir()?;
        let _ = std::fs::create_dir_all(&dir);
        ava_harness::transcript::Session::start(&dir, &self.workspace_path).ok()
    }

    /// 身份 sidechain 会话（R2.2/R2.3）：`named-<主会话 id 前 8 位|wf>-<identity>.jsonl`
    /// 固定 id，`open_or_start` 幂等续写（首 run 建档，后续 run 血缘延续，同身份
    /// 跨 run 命中同一 JSONL）；失败降级不落盘（含 identity 含路径分隔符等非法
    /// 形态——open_or_start 校验拒绝，回退一次性 id）。
    fn named_sidechain_session(&self, identity: &str) -> Option<ava_harness::transcript::Session> {
        let dir = self.subagents_dir()?;
        let scope = self
            .main_session_id
            .as_deref()
            .map(|s| s.chars().take(8).collect::<String>())
            .unwrap_or_else(|| "wf".into());
        let session_id = format!("named-{scope}-{identity}");
        let _ = std::fs::create_dir_all(&dir);
        ava_harness::transcript::Session::open_or_start(&dir, &self.workspace_path, &session_id)
            .ok()
    }

    /// per-identity 串行锁（R2.5）：Map 短临界区 insert-or-get，锁本体由调用方
    /// 跨 await 持有。
    fn named_lock(&self, identity: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.named_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(identity.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// `before_tool_call` 装配：plan 门禁 + Inherit 审批桥（先门禁后审批）。
    /// `sidechain` 用于审批审计落盘（asked/decided 成对，对齐 dsh）。
    fn before_tool_call(
        &self,
        opts: &SubAgentOptions,
        agent_id: &str,
        cancel: &CancellationToken,
        sidechain: &Option<Arc<Mutex<ava_harness::transcript::Session>>>,
    ) -> Option<BeforeToolCall> {
        let gate_hook = self
            .plan_gate
            .clone()
            .filter(|probe| probe())
            .map(gate::plan_gate_hook);
        let approval_hook = match (opts.permission, &self.parent) {
            (SubAgentPermission::Inherit, Some(parent)) => {
                Some(child_approval_hook(parent, agent_id, cancel, sidechain))
            }
            _ => None,
        };
        match (gate_hook, approval_hook) {
            (Some(g), Some(a)) => Some(gate::chain(g, a)),
            (Some(g), None) => Some(g),
            (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
}

impl SubAgentHost for SubAgentHostImpl {
    fn run<'a>(
        &'a self,
        prompt: &'a str,
        opts: SubAgentOptions,
        on_progress: Option<SubAgentProgressFn>,
    ) -> Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        Box::pin(self.run_inner(prompt, opts, on_progress))
    }
}

/// Inherit 桥：共享父级判定层/审批器/取消令牌的子级审批钩子；审批请求带
/// `subagent:{agent_id}` 来源徽标（`PermissionRequest.source_agent_id`，M7 既有
/// 字段）后走父级 WS 通道——审批卡片据此展示子代理来源（设计 §4.3）。
///
/// 后台子代理（`tokio::spawn` 执行）无人值守：配置了审批超时（P2-3）时审批器
/// 包一层 [`TimeoutApprover`]，等待超限自动拒绝，拒绝理由经
/// `with_deny_reason` 覆写为超时语义。
fn child_approval_hook(
    parent: &ParentApproval,
    agent_id: &str,
    cancel: &CancellationToken,
    sidechain: &Option<Arc<Mutex<ava_harness::transcript::Session>>>,
) -> BeforeToolCall {
    let badge = format!("subagent:{agent_id}");
    let emit: ApprovalEmitter = {
        let badge = badge.clone();
        let inner = Arc::clone(&parent.emit);
        Arc::new(move |request: &PermissionRequest| {
            let mut tagged = request.clone();
            tagged.source_agent_id = Some(badge.clone());
            inner(&tagged);
        })
    };
    // 审计落盘（对齐 dsh approval/* 成对审计）：写 sidechain，payload 补
    // `source` 徽标；无 sidechain（不落盘子代理）时不审计。
    let audit: Option<crate::bridges::approval::ApprovalAuditSink> =
        sidechain.as_ref().map(|session| {
            let session = Arc::clone(session);
            let badge = badge.clone();
            Arc::new(move |kind: &str, payload: &serde_json::Value| {
                let mut enriched = payload.clone();
                enriched["source"] = serde_json::Value::String(badge.clone());
                let uuid = ava_harness::transcript::next_uuid();
                let _ = session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .append_notice(&uuid, kind, &enriched.to_string());
            }) as crate::bridges::approval::ApprovalAuditSink
        });
    let approver: Arc<dyn Approver> = match parent.approval_timeout {
        Some(timeout) => Arc::new(TimeoutApprover {
            inner: Arc::clone(&parent.approver),
            timeout,
        }),
        None => Arc::clone(&parent.approver),
    };
    let mut bridge = ApprovalBridge::new(
        SessionPermissionEngine {
            state: Arc::clone(&parent.mode),
        },
        parent
            .metadata
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        approver,
        cancel.clone(),
        emit,
    );
    bridge = match audit {
        Some(audit) => bridge.with_audit(audit),
        None => bridge,
    };
    if parent.approval_timeout.is_some() {
        bridge = bridge.with_deny_reason(
            "approval timed out and was auto-denied (subagent deny-after-timeout)".into(),
        );
    }
    Arc::new(bridge).hook()
}

/// 带时限的审批器包装（P2-3 deny-after-timeout）：审批等待超过 `timeout` 自动
/// 拒绝（`ApprovalOutcome::Deny`），避免后台子代理无人值守时无限挂起；其余
/// 决策与常驻授权前置检查透传内层审批器。
struct TimeoutApprover {
    inner: Arc<dyn Approver>,
    timeout: Duration,
}

#[async_trait::async_trait]
impl Approver for TimeoutApprover {
    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        match tokio::time::timeout(self.timeout, self.inner.approve(request)).await {
            Ok(outcome) => outcome,
            Err(_) => ApprovalOutcome::Deny,
        }
    }

    async fn pre_approved(&self, request: &PermissionRequest) -> bool {
        self.inner.pre_approved(request).await
    }
}

/// sidechain 终态 result item：所有退出路径统一落盘（每 run 一条，对齐主会话
/// `record_run_result` 语义），回读时可区分正常完成 / 中断 / 错误。usage 不传
/// （子代理无可靠 max_tokens 来源，不硬编码）；落盘失败静默容忍，不改主流程结果。
fn record_sidechain_result(
    sidechain: &Option<Arc<Mutex<ava_harness::transcript::Session>>>,
    status: &str,
) {
    if let Some(shared) = sidechain {
        TranscriptBridge::shared(Arc::clone(shared), None).record_run_result(status, None, None);
    }
}

/// 子代理压缩事件发射器：无会话事件流，降级 tracing 日志（`Summary` 摘要
/// 文本由 persist notice 落盘承载，不重复记录；UI 转发列为 P3 观测扩展）。
fn compaction_tracing_emit(agent_id: &str) -> CompactionEmitter {
    let agent_id = agent_id.to_string();
    Arc::new(move |event: &CompactionEvent| match event {
        CompactionEvent::Start { source } => {
            tracing::info!(agent_id = %agent_id, source = %source, "子代理上下文压缩开始");
        }
        CompactionEvent::Summary {
            pre_tokens,
            post_tokens,
            ..
        } => {
            tracing::info!(
                agent_id = %agent_id,
                pre = pre_tokens,
                post = post_tokens,
                "子代理上下文压缩摘要落定"
            );
        }
        CompactionEvent::End {
            outcome,
            reason,
            pre_compact_tokens,
            post_compact_tokens,
            ..
        } => {
            tracing::info!(
                agent_id = %agent_id,
                outcome = outcome.as_str(),
                reason = reason.as_ref().map(std::convert::AsRef::as_ref),
                pre = pre_compact_tokens,
                post = post_compact_tokens,
                "子代理上下文压缩终态"
            );
        }
        CompactionEvent::Prune {
            count,
            tokens_saved,
        } => {
            tracing::debug!(agent_id = %agent_id, count, tokens_saved, "子代理工具结果裁剪");
        }
    })
}

/// 门面 `ProviderResolver` 端口实现：经 server Router 解析（模型名 →
/// `ResolvedProvider`），再转换为 harness [`ResolvedModel`]（llm 流由 provider 构造）。
struct RouterResolver {
    router: Arc<Mutex<ProviderRouter>>,
    default_model: String,
    /// 父装配分区键（索引一致性保障，见 `ProviderRouter::ensure_index_for`）。
    partition_key: String,
}

impl ProviderResolver for RouterResolver {
    fn resolve(&self, model: Option<&str>) -> Result<ResolvedModel, String> {
        let rp = assembly::provider::resolve(
            &self.router,
            Some(&self.partition_key),
            &self.default_model,
            model,
        )?;
        Ok(ResolvedModel {
            llm: assembly::provider::llm_stream(&rp),
            bare_model: rp.bare_model,
            vision: rp.vision,
            capabilities: rp.capabilities,
        })
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
