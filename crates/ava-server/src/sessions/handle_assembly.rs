//! 会话 run 句柄装配（M10c-3，设计 `docs/ava-server/design/ava-m10-engine-removal-design.md`
//! §4.1 / §6）：把 [`SessionService`] 的装配能力折算为 [`SessionRunHandle`]，
//! 并承接 create（`startup`）与懒恢复（`resume`）两条激活路径。
//!
//! - [`build_run_handle`]：依赖快照 + 交互端口 + 子代理接线 + 压缩策略 +
//!   goal 自动续跑 + steering 队列 → 句柄（工具面/提示词在 `start_run` 装配）；
//! - [`get_or_load_handle`]：host 查找 → meta → JSONL 恢复 → 句柄重建 →
//!   压缩边界恢复 → 激活（外围消费方与 WS 订阅的统一入口）；
//! - [`activate_run_handle`]：注册 + 广播通道 + session_start 钩子（meta
//!   注入段入 `pending_meta` 槽，下轮 `start_run` 生效）；指令 notice 已迁
//!   instructions source 首轮基线注入回调（`on_first_baseline`）。
//!
//! 引擎路径（`build_registry` / `build_prompt_builder` / `get_or_load_manager`）
//! 保留至 M10d 外围消费方迁移后统一收口；transcript 双实例（句柄与懒恢复
//! manager 各持一份）在 M10d 收口（append-only JSONL 文件级安全）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ava_harness::tools::ports::{PlanApprover, QuestionAsker, SessionContext};
use ava_harness::tools::{Approver, PermissionRequest};
use ava_harness::transcript::projection::SessionHeader;
use ava_harness::transcript::{
    next_uuid, Session, SessionStore, TranscriptBlock, TranscriptItem, UserPartition,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::approval::reviewer::{
    snapshot_intent, AutoReview, AutoReviewer, IntentLimits, IntentSnapshot, IntentSource,
    LlmAutoReviewer, ReviewerConfig,
};
use crate::assembly::interactive::InteractiveDeps;
use crate::assembly::AssemblyScope;
use crate::bridges::approval::ApprovalEmitter;
use crate::bridges::history::load_history;
use crate::bridges::subagent::SubagentEmitter;
use crate::instructions::InstructionsLoader;
use crate::session_projection::SessionProjectionDriver;
use crate::session_run::{
    build_strategy, CompactionSetup, SessionEvent, SessionEventEmitter, SessionRunHandle,
    SessionRunHost,
};
use crate::subagent::{ParentApproval, SubagentWiring};
use ava_harness::compaction::{
    CompactionConfig, CompactionState, MeasureFn, MeterEvent, PersistedCompaction,
    PersistedContextSwitch, ProviderSummarizer,
};

use super::continuation::GoalFollowUp;
use super::prompt::instructions_notice;
use super::SessionService;
use super::{ApprovalTier, RegistryScope, SessionPermissionEngine};

/// 构造会话 run 句柄（create 与懒恢复共用）。
///
/// `agent_name` / `agent_prompt`：恢复路径的智能体绑定（`None` = 主智能体，
/// 未绑定即 `None`）。
/// `approver_override`：审批器覆盖（ACP 会话注入 per-session
/// `DelegatingApprover`，转发 `session/request_permission`；`None` 用全局
/// WS 审批器——无人值守会话装配即固定 Full 档，引擎不产生审批请求）。
/// 返回 `句柄`：指令注入通知文案已迁至 instructions source 首轮基线注入
/// 时的回调下发（`on_first_baseline`，经 [`ReminderBusInputs`] 传入总线）。
#[allow(clippy::too_many_arguments)]
pub(super) async fn build_run_handle(
    svc: &SessionService,
    partition: &ava_harness::transcript::UserPartition,
    ws: &Path,
    session_id: &str,
    session_type: &str,
    transcript: Session,
    registry_scope: RegistryScope,
    additional_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
    agent_name: Option<String>,
    agent_prompt: Option<String>,
    todo_store_path: Option<PathBuf>,
    approver_override: Option<Arc<dyn Approver>>,
    // 既有常驻 driver 的 inbox 队列实例（诊断 D1）：registry 未命中但常驻
    // driver 仍存活（`drop_run_handle` / 竞态覆盖形态）时，句柄重建复用同一
    // 队列——忙时入队、run 装配 hooks、收尾 pull-up 消费三者同源，旧队列
    // 未消费条目不因重建分离滞留。`None` = 全新队列（journal 重放恢复）。
    steering_override: Option<Arc<crate::steering::SteeringQueue>>,
    // 成员级模型覆盖（ADR-013 D2 / ADR-014）：`Some` 且非空时替代默认模型解析
    // 全程（provider 解析、`deps.default_model`、窗口/压缩/摘要/auto_review）。
    model_override: Option<String>,
) -> Result<Arc<SessionRunHandle>, String> {
    // 默认模型读取链（P2-a-2）：会话内选择 → 策略表 conversation → 分区首个
    // 启用模型 → 装配期兜底。链路全空说明该账号从未配置模型，直接给可行动提示
    // （不要落到 provider 解析报笼统的「未找到 Provider」）。
    let resolved_default = svc.resolve_default_model(partition, Some(session_id));
    let override_model = model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if resolved_default.trim().is_empty() && override_model.is_none() {
        return Err("未配置对话模型：请先在「设置 → 模型」中添加模型".to_string());
    }
    let effective_model = override_model
        .clone()
        .unwrap_or_else(|| resolved_default.clone());
    let bare_default = crate::utils::bare_model(&effective_model);
    let provider = {
        let mut router = svc.router.lock().unwrap_or_else(PoisonError::into_inner);
        // 请求分区与索引分区不一致（启动期活跃身份 ≠ 本请求身份）时懒重建，
        // 消除多账号登录态共存下 resolve 落空（见 ProviderRouter::ensure_index_for）。
        router.ensure_index_for(Some(&crate::providers::router::ProviderRouter::partition_key(
            partition,
        )));
        router.resolve_arc_checked(&effective_model).map_err(|e| {
            if override_model.is_some() {
                format!("成员模型 {effective_model} 不可用：{e}")
            } else {
                format!("默认模型 {effective_model} 不可用：{e}")
            }
        })
    }?;
    // 权限模式状态：plan 门禁 / 决策层 / 交互 session_context / 子代理父级审批
    // 共用同一 Arc（会话级 `session_permissions` 状态共享语义）。缺记录时先
    // 从 transcript 水合（进程重启后引擎侧 plan 门禁恢复）。
    let mode_state = svc.mode_state_for_workspace(partition, session_id, ws);
    // 装配依赖快照 + 会话级附加工具合并（群聊工具集等按会话注入的工具集；
    // 原生 Arc 共享直通，G8）。
    let mut deps = svc.assembly_deps(partition, Some(session_id));
    if override_model.is_some() {
        // 工具层与 `prepare_request` 基线比对读 `deps.default_model`：覆盖模型
        // 须在此同步，否则成员仍按全局默认模型运行。
        deps.default_model = effective_model.clone();
    }
    deps.extra_tools.extend(additional_tools);
    let mut agent_prompt = agent_prompt;
    // butler 会话注入总管家系统提示词（§5.1 角色与职责 + §5.6 安全纪律章节，
    // discipline.md 可整章覆盖）：无智能体绑定时占位 agent_prompt 槽（恢复路径
    // agent_prompt 恒 None；create 路径亦 None）。用户身份锚点取个人中心活跃
    // 用户（昵称优先，与前端个人资料同源），无登录会话回退 OS 账号；专家名册
    // 锚点注入智能体广场名册（与前端「智能体广场」页同源，AgentManager.list），
    // 供派发选型（§2.2 智能体感知派发）。
    if session_type == crate::butler::BUTLER_SESSION_TYPE && agent_prompt.is_none() {
        let user_label = svc
            .auth
            .as_ref()
            .and_then(|auth| auth.active_user())
            .map(|u| {
                let nick = u.nickname.trim();
                if nick.is_empty() {
                    u.username.clone()
                } else {
                    nick.to_string()
                }
            });
        let agents_md = crate::butler::prompt::agents_section(&svc.expert_store.list(None));
        agent_prompt = Some(crate::butler::prompt::system_prompt(
            partition,
            &svc.data_dir,
            user_label.as_deref(),
            &agents_md,
        ));
    }
    // butler 会话注入总管家专属工具面（§5.2 五件 scoped 工具；身份即授权
    // D3——仅 `session_type == "butler"` 装配，其他会话结构性不可见）。
    if session_type == crate::butler::BUTLER_SESSION_TYPE {
        if let Some(butler_deps) = svc.butler_deps() {
            deps.extra_tools.extend(crate::butler::tools::build_all(
                svc,
                partition,
                session_id,
                butler_deps,
            ));
        }
    }
    // 记忆工具按会话 workspace 隔离（M3 per-workspace）：SaveMemory/RecallMemory
    // 落到 projects/<hash(ws)>/memory（create/resume/团队成员/ACP 四路径共用此
    // 装配点，一处覆盖）；解析失败降级为该会话无记忆工具（warn 可观测）。
    if let Some(memory) = &svc.memory {
        match memory.store_for(partition, ws) {
            Ok(store) => {
                // 系统级全局库绑定（`<data_dir>/memory/`）：SaveMemory/UpdateMemory
                // 的 `scope=system` 落点 + 读类工具跨库兜底（注入索引中的全局行
                // 可达）；解析失败降级为纯项目级工具面（warn 可观测）。
                let global = ava_harness::memory::MemoryPaths::global_in(partition)
                    .ok()
                    .map(ava_harness::memory::MemoryStore::new);
                deps.extra_tools
                    .extend(ava_harness::memory::tool::memory_tools(store, global));
            }
            Err(e) => tracing::warn!(
                session = %session_id,
                error = %e,
                "memory store resolve failed, session memory tools disabled"
            ),
        }
    }
    // 会话历史检索（§3.3 对齐 dsh session-query 最小集）：跨会话全文搜索 +
    // 命中上下文读取；授权边界 = 装配分区 + 会话 workspace 派生的
    // projects/<hash> 目录，其他 workspace 会话结构性不可见。只读免审批；
    // 结果排除调用方会话自身。
    deps.extra_tools
        .push(Arc::new(crate::session_query::SessionSearch::new(
            partition.clone(),
            ws.to_path_buf(),
            session_id.to_string(),
        )));
    deps.extra_tools
        .push(Arc::new(crate::session_query::SessionRead::new(
            partition.clone(),
            ws.to_path_buf(),
        )));
    // 定时任务公共工具面（增查改删四件，`crate::task_tools`）：所有智能体会话
    // 共用——SOLO 对话、butler 等皆可自设定时提醒并管理既有任务（agent 自建不
    // 限 butler）。任务落 tasks 表 source='butler' 存储标签（展示 `agent`），到期
    // 投递提醒信件到 butler 常驻会话（ButlerHost::ensure 启动期保证存在）；
    // 共享 MAX_AGENT_TASKS 护栏。
    if let Some(tasks) = svc.task_manager() {
        deps.extra_tools.extend(crate::task_tools::build_all(tasks));
    }
    // 无人值守会话（task / 群聊唤起 / 团队成员 / butler）：无人响应人工审批，
    // 装配即固定 Full 审批档（R4 收敛，替代 TaskAutoApprover 特例类；deny 规则
    // 仍优先拦截）。butler 工具面天然无写类工具（设计 §5.1：变更一律经派发
    // 会话执行），Full 档仅覆盖其派发/读工具免审批挂起，写能力护栏收敛在
    // 派发工具内部安全检查。ACP 会话审批经 approver_override 的
    // DelegatingApprover 转发协议回执，保持默认档位。
    if session_type == "task"
        || session_type == "group_chat"
        || session_type == "team_member"
        || session_type == "butler"
    {
        mode_state.set_tier(ApprovalTier::Full);
    }
    // 审批器：调用方覆盖（ACP per-session DelegatingApprover）优先，否则全局
    // WS 审批器（无人值守会话已固定 Full 档，审批不触发，无 600s 超时问题）。
    let approver = approver_override.unwrap_or_else(|| Arc::clone(&svc.approver));
    // 会话投影驱动器（投影契约 Phase 1）：以既有 items 水合到当前水位后注册为
    // transcript append 观察者——落盘成功即同步折叠派生视图；驱动器与 transcript
    // 实例同生命周期（挂在 run 句柄上）。锁序恒为 transcript → projection
    // （观察者回调发生在 append 持 transcript 锁内），下方水合按同序嵌套取锁。
    let projection_header = SessionHeader::from_session(&transcript);
    let transcript = Arc::new(Mutex::new(transcript));
    let projection = Arc::new(Mutex::new(SessionProjectionDriver::new(projection_header)));
    {
        let session = transcript.lock().unwrap_or_else(PoisonError::into_inner);
        projection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replay(&session.items);
    }
    // 投影观察者（Phase 3）：折叠 + 增量广播——on_append 产出的逐键 delta 经
    // session_broadcast 推 `projection_delta`（tokio broadcast 同步 send，非
    // 阻塞；回调发生在 append 持 transcript 写锁内，广播不触碰其他锁，锁序恒
    // transcript → projection 无死锁）。
    let projection_observer = Arc::clone(&projection);
    let projection_broadcast = svc.runtime.session_broadcast();
    let projection_sid = session_id.to_string();
    transcript
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add_observer(Arc::new(move |item: &TranscriptItem| {
            let deltas = projection_observer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .on_append(item);
            for delta in deltas {
                projection_broadcast(
                    &projection_sid,
                    &SessionEvent::ProjectionDelta {
                        key: delta.key,
                        as_of_seq: delta.as_of_seq,
                        value: delta.value,
                    },
                );
            }
        }));
    // 模式变更记录器：引擎侧两轴变更（EnterPlanMode 工具 / plan 审批退出）的
    // 成对落盘 + 广播入口——闭包快照调用时状态（调用点已在状态迁移完成后触发）。
    let mode_record: Arc<dyn Fn() + Send + Sync> = {
        let state = Arc::clone(&mode_state);
        let transcript = Arc::clone(&transcript);
        let broadcast = svc.runtime.session_broadcast();
        let sid = session_id.to_string();
        Arc::new(move || {
            super::mode_sync::record_mode_change(&state, &transcript, &broadcast, &sid);
        })
    };
    // 无人值守交互（task / 团队成员 / ACP / butler）：plan 提议自动批准 + 提问
    // 降级固定应答。ACP 协议仅有 `session/request_permission` 回填通道，
    // plan/question/directory 三类交互无协议方法（旧 bridge 亦仅把 PlanProposed
    // 映射为 `SessionUpdate::Plan` 通知不等回执），故 ACP 会话取 unattended 交互
    // 语义，审批交互经 approver_override 保留。butler 常驻无人响应（且按 D12
    // 不使用 AskUserQuestion），同取 unattended 交互语义。
    let unattended = session_type == "task"
        || session_type == "team_member"
        || session_type == "acp"
        || session_type == "butler";
    // plan 提议审批：批准后按所选执行模式退出 plan；无人值守会话自动
    // 批准计划并采用 Auto 执行模式（避免 WsPlanApprover 超时挂起）。
    let plan_inner: Arc<dyn PlanApprover> = if unattended {
        Arc::new(crate::approval::TaskAutoPlanApprover)
    } else {
        // 会话作用域包装（阶段 C）：组合键 = session_id + plan，消除全局单例
        // 表跨会话同 plan 文本互相覆盖。
        Arc::new(crate::approval::SessionScopedPlanApprover {
            session_id: session_id.to_string(),
            inner: Arc::clone(&svc.plan_approver),
        })
    };
    let plan_approver: Arc<dyn PlanApprover> =
        Arc::new(crate::sessions::mode::AutoExitPlanApprover {
            inner: plan_inner,
            state: Arc::clone(&mode_state),
            on_exit: Some(Arc::clone(&mode_record)),
        });
    // 窗口契约（B 阶段，S2「窗口有主」）：装配期解析默认模型窗口（显式配置
    // > 静态表 > 默认）——交互占用分母同源；Default 来源 tracing warn 留痕
    // （fail-loud，不下发前端）。
    let configured = svc
        .router
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .model_context_window(bare_default);
    let window_resolution = crate::window_contract::resolve_window(bare_default, configured);
    if window_resolution.source == crate::window_contract::WindowSource::Default {
        tracing::warn!(
            session = %session_id,
            model = %bare_default,
            window = window_resolution.window,
            "模型窗口未经显式配置且静态能力表未命中，按默认值兜底"
        );
    }
    // 快照 slot 投影（H2 对齐 dsh runtime-context）：goal/todo/skills/memory
    // 注入为 surface 上同 slot 唯一的可替换节点；同一实例注入 LoopConfig
    //（preStep drain）与压缩策略（折叠 note_folded 驱动重建）。todo 路径与
    // TodoWrite 工具派生一致（覆盖优先，缺省派生）；memory store 按会话
    // workspace 解析（对齐原装配期 MemoryInjectionResolved 口径）。
    // 上移至交互端口构造前（F）：measure 闭包捕获策略 Arc，交互/提醒总线
    // 共享同一测量出口。
    let todo_path = todo_store_path.clone().unwrap_or_else(|| {
        crate::assembly::tools::todo_store_path(partition, ws, Some(session_id))
    });
    let runtime_context = crate::session_run::reminders::runtime_context_slots(
        crate::session_run::reminders::RuntimeContextInputs {
            partition: partition.clone(),
            workspace: ws.to_path_buf(),
            session_id: session_id.to_string(),
            todo_store_path: Some(todo_path),
            skill_catalog: svc.skill_catalog.clone(),
            memory: svc.memory_injection.as_ref().and_then(|injection| {
                let ws = ava_harness::transcript::canonical_workspace_root(ws);
                // 系统级全局库（`<data_dir>/memory/`）在前优先占预算，项目级
                // 库随后；任一 store 解析失败仅跳过该库，不阻断注入。
                let global = ava_harness::memory::MemoryPaths::global_in(partition)
                    .ok()
                    .map(ava_harness::memory::MemoryStore::new);
                ava_harness::memory::MemoryPaths::resolve_in(partition, &ws, None)
                    .ok()
                    .map(|paths| {
                        let mut stores = global.into_iter().collect::<Vec<_>>();
                        stores.push(ava_harness::memory::MemoryStore::new(paths));
                        (stores, injection.limits)
                    })
            }),
        },
    );
    // 压缩策略：overhead 先建零值，`start_run` 装配后以
    // `estimate_overhead(system_prompt, tools_json_bytes)` 刷新。窗口契约（B）：
    // `window_override` 仅承载 reactive 自愈写入的**输入侧**真值（装配不再
    // 种子化）；显式配置窗口走 `window_resolution`（总窗口口径，阈值派生由
    // 策略内部扣减输出预留），UI 占比分母（`context_display_window` 同口径）。
    let compaction_config = CompactionConfig {
        window_override: None,
        model: bare_default.to_string(),
        ..CompactionConfig::default()
    };
    let summarizer = Arc::new(ProviderSummarizer::new(Arc::clone(&provider), bare_default));
    let broadcast = svc.runtime.session_broadcast();
    let compaction = build_strategy(
        session_id,
        Arc::clone(&transcript),
        CompactionSetup {
            config: compaction_config,
            summarizer,
            overhead_tokens: 0,
            ws_root: ws.to_path_buf(),
        },
        &broadcast,
        CancellationToken::new(),
        Some(Arc::clone(&runtime_context)),
    );
    // 窗口契约种子（B）：装配解析 + 恢复登记覆盖——「读本会话最近一次登记的
    // 窗口」的连续性（重启后 pre-first-run 的分母即正确）。
    compaction.set_window_resolution(bare_default, window_resolution);
    restore_window_seed(&transcript, &compaction, bare_default);
    restore_window_override_seed(&transcript, &compaction, bare_default);
    // F 单一出口：占用测量端口（meter 投影实时计算，无共享槽），消费点同源
    // ——InteractiveDeps（GetContextRemaining）/ ContextBudget 提醒 source /
    // sessions pill（句柄持有同一策略实例，`context_usage` API 走 measure）。
    let measure: MeasureFn = {
        let compaction = Arc::clone(&compaction);
        Arc::new(move || compaction.measure().map(Into::into))
    };
    // 交互端口（五个交互工具的会话接线）。团队成员无人值守：提问降级固定应答。
    let interactive = Arc::new(InteractiveDeps {
        question_asker: Some(if unattended {
            Arc::new(super::TeamUnattendedAsker) as Arc<dyn QuestionAsker>
        } else {
            Arc::clone(&svc.question_asker)
        }),
        // 会话作用域包装（阶段 C）：组合键 = session_id + path，消除全局单例
        // 表跨会话同目录互相覆盖。
        directory_requester: Some(Arc::new(crate::approval::SessionScopedDirectoryRequester {
            session_id: session_id.to_string(),
            inner: Arc::clone(&svc.directory_requester),
        })),
        plan_approver: Some(plan_approver),
        session_context: Some(Arc::clone(&mode_state) as Arc<dyn SessionContext>),
        measure: Arc::clone(&measure),
        context_window: window_resolution.window,
        transcript: Arc::clone(&transcript),
        mode_change_recorder: Some(mode_record),
        pending_handoff: Arc::new(Mutex::new(None)),
    });
    // 子代理接线：领域事件直发（presentation 声明 / 边界识别 → 会话广播）+ 父级
    // 审批（广播-only emit——`runtime.pending_approvals` 由广播桥统一登记）+
    // plan 门禁探针（plan 激活时子代理强制只读）+ 任务注册表 + 专家存储。
    let approval_metadata = Arc::new(Mutex::new(HashMap::new()));
    let sub_broadcast = svc.runtime.session_broadcast();
    let sub_sid = session_id.to_string();
    let emitter: SubagentEmitter = Arc::new(move |event: &SessionEvent| {
        sub_broadcast(&sub_sid, event);
    });
    let pa_broadcast = svc.runtime.session_broadcast();
    let pa_sid = session_id.to_string();
    let parent_emit: ApprovalEmitter = Arc::new(move |request: &PermissionRequest| {
        pa_broadcast(
            &pa_sid,
            &SessionEvent::PermissionRequired {
                request: request.clone(),
            },
        );
    });
    let gate_state = Arc::clone(&mode_state);
    let subagent = SubagentWiring {
        emitter,
        parent_approval: Some(ParentApproval {
            mode: Arc::clone(&mode_state),
            metadata: Arc::clone(&approval_metadata),
            approver: Arc::clone(&approver),
            emit: parent_emit,
            approval_timeout: crate::subagent::approval_timeout_from_env(),
        }),
        plan_gate: Some(Arc::new(move || gate_state.is_plan())),
        task_registry: Arc::clone(&svc.task_registry),
        expert_store: Some(Arc::clone(&svc.expert_store)),
        team_tools_enabled: crate::subagent::team_tools_enabled_from_env(),
        worktree_manager: match ava_worktree::WorktreeManager::discover(ws).await {
            Ok(manager) => Some(Arc::new(manager)),
            // 非 git 工作区：worktree 隔离不可用（子代理请求隔离时硬失败提示）。
            Err(_) => None,
        },
        llm: None,
    };
    // goal 自动续跑（轮末 `get_follow_up_messages` 判定，M10c-4 组合 steering
    // 队列）：完成判定为模型自主标记（对齐 codex），无独立 evaluator。
    let goal_store =
        ava_harness::transcript::goal::GoalStore::new_in(partition, ws, Some(session_id));
    let goal_broadcast = svc.runtime.session_broadcast();
    let goal_sid = session_id.to_string();
    let goal_emit: SessionEventEmitter = Arc::new(move |event| goal_broadcast(&goal_sid, event));
    // A3-1 T7b：butler 常驻会话关闭 goal 自动续跑——立项即 goal 时若每轮续跑，
    // 会与 30min 心跳形成两套竞争节奏（无人值守连续空烧）。立项推进改由
    // 「结算信件 + 心跳」单一节奏驱动。
    let continuation_allowed = session_type != crate::butler::BUTLER_SESSION_TYPE;
    let goal = Arc::new(GoalFollowUp::new(
        goal_store,
        goal_emit,
        continuation_allowed,
    ));
    // 提醒总线（M-reminder 提交 2/3）：增量对账（instructions）+ 边沿型
    //（plan / swarm / context）source 汇集；快照型状态（goal / todo / skills /
    // memory）已迁 slot 投影（上方 runtime_context）。
    let swarm_mode = Arc::new(Mutex::new(false));
    let bus_compaction = Arc::clone(&compaction);
    // 指令注入通知文案（前端 toast；与 `build_prompt_builder` 同源发现语义）：
    // 由 instructions source 首轮 full_baseline 确认注入时经回调下发
    // （落盘 + 广播成对）——通知时点与真实注入同 poll（对齐 dsh「折入批次」）。
    let notice_text = instructions_notice(&InstructionsLoader::new(&svc.data_dir, ws).files());
    let notice_broadcast = svc.runtime.session_broadcast();
    let on_first_baseline: Option<Arc<dyn Fn() + Send + Sync>> = notice_text.map(|text| {
        let notice_transcript = Arc::clone(&transcript);
        let notice_broadcast = notice_broadcast;
        let notice_sid = session_id.to_string();
        Arc::new(move || {
            let uuid = next_uuid();
            let _ = notice_transcript
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .append_notice(&uuid, "instructions", &text);
            notice_broadcast(
                &notice_sid,
                &SessionEvent::Notice {
                    kind: "instructions".to_string(),
                    text: text.to_string(),
                    uuid,
                    usage: None,
                },
            );
        }) as Arc<dyn Fn() + Send + Sync>
    });
    let reminder_bus = Arc::new(crate::session_run::reminders::reminder_bus(
        crate::session_run::reminders::ReminderBusInputs {
            data_dir: svc.data_dir.clone(),
            workspace: ws.to_path_buf(),
            mode_state: Arc::clone(&mode_state),
            swarm_enabled: Arc::clone(&swarm_mode),
            context: Some((
                Arc::clone(&measure),
                Arc::new(move || bus_compaction.boundary_generation()),
            )),
            on_first_baseline,
        },
    ));
    // 队列恢复（D2）：正序重放 journal（queued/injected/updated/cancelled），
    // 重建跨重启存活的插话与排队条目（通知类 follow-up 不入 journal 不恢复）。
    // `steering_override` 存在时跳过重放直接复用常驻 inbox 实例（诊断 D1）：
    // 活实例即权威，重放反而会造出第二个队列实例导致条目分离滞留。
    let steering: Option<Arc<crate::steering::SteeringQueue>> = Some(match steering_override {
        Some(queue) => queue,
        None => Arc::new(crate::session_run::queue_journal::rebuild_queue(
            &transcript
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .items,
        )),
    });
    // AI 审核装配（Auto 档 Critical 调用先经 Reviewer 三态裁决）：配置来自
    // `app-settings.json` 的 `permission.reviewer`，`None` = 未装配或开关关闭
    // （回退今日行为：Critical 直接弹人工审批卡）。
    let auto_review = svc.app_settings.as_ref().and_then(|settings| {
        let config = ReviewerConfig::from_settings(&settings.permission());
        if !config.enabled {
            return None;
        }
        let model = config
            .model
            .clone()
            .unwrap_or_else(|| bare_default.to_string());
        let reviewer_provider = if model == bare_default {
            Arc::clone(&provider)
        } else {
            svc.router
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .resolve_arc(&model)
                .unwrap_or_else(|| Arc::clone(&provider))
        };
        // 思考开关形态取自审核路由自己的能力声明（ADR-001 D6）：与审核
        // provider/model 同源，避免主模型是 vLLM、审核模型是 DeepSeek 时用错形态。
        let reviewer_caps = svc
            .router
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .model_capabilities(crate::utils::bare_model(&model));
        if reviewer_caps.is_none() {
            // 无模型条目时退回缺省 DeepSeek 形态（ADR-001 D6「取不到退回并 warn」）。
            tracing::warn!(
                session_id = %session_id,
                model = %model,
                "AI 审核路由未登记能力声明，思考形态退回缺省 DeepSeek（可能无法真正关思考）"
            );
        }
        let reviewer_thinking_format = reviewer_caps.and_then(|c| c.thinking_format);
        let reviewer: Arc<dyn AutoReviewer> = Arc::new(
            LlmAutoReviewer::new(reviewer_provider, model)
                .with_timeout(Duration::from_millis(config.timeout_ms))
                .with_thinking_format(reviewer_thinking_format),
        );
        // 意图快照来源：装配期捕获会话 transcript，锁争用时不阻塞（空快照 →
        // 审核倾向 escalate）。
        let limits = IntentLimits::from(&config);
        let intent_transcript = Arc::clone(&transcript);
        let intent: IntentSource = Arc::new(move || match intent_transcript.try_lock() {
            Ok(session) => snapshot_intent(&session, limits),
            Err(_) => IntentSnapshot::default(),
        });
        Some(Arc::new(AutoReview { reviewer, intent }))
    });
    let handle = Arc::new(SessionRunHandle {
        deps,
        workspace_path: ws.to_path_buf(),
        session_id: session_id.to_string(),
        agent_name: Mutex::new(agent_name),
        steering,
        permissions: SessionPermissionEngine {
            state: Arc::clone(&mode_state),
        },
        approver,
        // 钩子上下文的 permission_mode 为信息性字段：plan 覆盖呈现，否则为审批档位。
        hooks: svc.build_hook_runner(
            partition,
            ws,
            session_id,
            Some(if mode_state.is_plan() {
                "plan".to_string()
            } else {
                mode_state.tier().as_str().to_string()
            }),
        ),
        interactive: Some(interactive),
        skill: svc.skill_observer(partition, ws),
        skill_search: svc.skill_discovery(),
        subagent: Some(subagent),
        scope: map_scope(registry_scope),
        reminder_bus,
        runtime_context: Some(runtime_context),
        swarm_mode,
        transcript: Arc::clone(&transcript),
        projection: Arc::clone(&projection),
        compaction: Some(compaction),
        active: Mutex::new(None),
        run_cancel: Arc::new(Mutex::new(CancellationToken::new())),
        pending_meta: Mutex::new(Vec::new()),
        agent_prompt: Mutex::new(agent_prompt),
        approval_metadata,
        goal: Some(goal),
        turn_source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            crate::session_run::TurnSource::NonHuman as u8,
        )),
        todo_store_path,
        active_tools: Mutex::new(None),
        registry: Mutex::new(None),
        turn_overrides: Mutex::new(None),
        prompt_anchor: Mutex::new(None),
        pending_force: Mutex::new(None),
        force_pull_up: std::sync::OnceLock::new(),
        session_wiring: std::sync::OnceLock::new(),
        session_approval: std::sync::OnceLock::new(),
        escalation_emit: Arc::new(std::sync::OnceLock::new()),
        auto_review,
        cua_targets: svc.cua_targets.clone(),
    });
    // 指令注入通知文案已迁至 instructions source 首轮基线注入时的回调下发
    // （on_first_baseline，通知时点与真实注入同 poll）。
    Ok(handle)
}

/// 获取（或懒恢复）会话 run 句柄（设计 §4.1）：host 注册表命中即返回；未命中
/// （进程重启 / 首次访问）按 sessions_meta.json 找到工作区 → JSONL 恢复 →
/// 句柄重建 → 智能体绑定恢复 → 压缩边界恢复 → `resume` 激活。
pub(super) async fn get_or_load_handle(
    svc: &SessionService,
    partition: &UserPartition,
    id: &str,
) -> Result<Arc<SessionRunHandle>, String> {
    if let Some(handle) = svc.runtime.run_host.get().and_then(|host| host.handle(id)) {
        return Ok(handle);
    }
    let meta = svc.load_meta(partition);
    let m = match meta.get(id).cloned() {
        Some(m) => m,
        // 索引完好但缺该条目（历史损坏恢复遗漏/转正漏写）而 transcript 在盘：
        // 单条目自愈补建后继续恢复。磁盘即真相——列表本就扫盘可见，恢复句柄
        // 不得对同一会话报「未知会话」。
        None => svc
            .heal_missing_meta(partition, id)
            .ok_or_else(|| format!("未知会话: {id}"))?,
    };
    // butler 会话：transcript 落保留目录 `projects/_butler/`（与 create 路径
    // 一致，设计 §5.8）；其余会话按 meta.workspace_path 指纹恢复。
    let (ws, store) = if m.session_type == crate::butler::BUTLER_SESSION_TYPE {
        let ws = ava_harness::transcript::canonical_workspace_root(&svc.data_dir.join("butler"));
        let store = SessionStore::butler_in(partition).map_err(|e| e.to_string())?;
        (ws, store)
    } else {
        let ws = PathBuf::from(&m.workspace_path);
        let ws = ava_harness::transcript::canonical_workspace_root(&ws);
        let store = SessionStore::in_partition(partition, &ws).map_err(|e| e.to_string())?;
        (ws, store)
    };
    let session = store.load(id).map_err(|e| e.to_string())?;
    let (restore_scope, restore_tools) = svc
        .restore_scope_and_tools(partition, &m.session_type, id)
        .await;
    // 会话级智能体绑定恢复（重启/重载后身份保持）；绑定的智能体已被删除 →
    // 清除绑定回退主智能体（容错，不阻塞会话）。主会话（未绑定专家）默认
    // "Ava"，保证历史轮 user 消息的 agent_name 有定格标记（与创建路径一致）。
    let mut agent_name = Some("Ava".to_string());
    let mut agent_prompt = None;
    let mut agent_type = m.agent_type.clone();
    if let Some(agent_type_str) = m.agent_type.as_deref() {
        match svc.expert_store.get(agent_type_str) {
            Some(expert) => {
                let def = crate::agents::AgentDef::from_expert(expert);
                agent_prompt = Some(crate::agents::compile_system_prompt(&def));
                agent_name = Some(def.agent_name);
            }
            None => {
                tracing::warn!(
                    session = %id,
                    agent_type = agent_type_str,
                    "恢复会话：绑定的智能体已删除，回退主智能体并清除绑定"
                );
                agent_type = None;
                let mut meta = svc.load_meta(partition);
                if let Some(m) = meta.get_mut(id) {
                    m.agent_type = None;
                }
                svc.save_meta(partition, &meta);
            }
        }
    }
    // 诊断 D1：registry 未命中但常驻 driver 仍存活时（drop_run_handle /
    // 竞态覆盖形态），句柄重建复用其 inbox 队列实例，避免忙时入队（新句柄
    // 队列）与装配 hooks / pull-up 消费（旧 inbox）分离，条目滞留待下次
    // 投递才被连带消费。
    let steering_override = svc
        .runtime
        .run_host
        .get()
        .and_then(|host| host.resident_inbox(id));
    let handle = build_run_handle(
        svc,
        partition,
        &ws,
        id,
        &m.session_type,
        session,
        restore_scope,
        restore_tools,
        agent_name,
        agent_prompt,
        /*todo_store_path*/ None,
        /*approver_override*/ None,
        steering_override,
        /*model_override*/ None,
    )
    .await?;
    restore_compaction_state(&handle);
    restore_meter(&handle);
    // 恢复路径独立 trace 根：进程重启后原锚点丢失，会话作为新 trace 的根。
    svc.runtime
        .set_session_anchor(id, ava_telemetry::SessionTraceAnchor::new_root(id));
    activate_run_handle(svc, &handle, "resume", agent_type.as_deref()).await?;
    Ok(handle)
}

/// 激活句柄（create `startup` / 恢复 `resume` 共用）：注册进 host → 建立事件
/// 与浏览器广播通道（幂等，已存在则复用）→ session_start 钩子（meta 注入段入
/// `pending_meta` 槽；预填输入广播 `session_initial_message`，单次消费语义）。
pub(super) async fn activate_run_handle(
    svc: &SessionService,
    handle: &Arc<SessionRunHandle>,
    source: &str,
    agent_type: Option<&str>,
) -> Result<(), String> {
    let id = handle.session_id.clone();
    let host = svc
        .runtime
        .run_host
        .get()
        .ok_or_else(|| "session run host 未装配".to_string())?;
    SessionRunHost::register(host, Arc::clone(handle));
    svc.runtime
        .broadcast
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(id.clone())
        .or_insert_with(|| broadcast::channel(256).0);
    svc.runtime
        .browser_broadcast
        .write()
        .await
        .entry(id.clone())
        .or_insert_with(|| broadcast::channel(256).0);
    // 成员级模型覆盖（ADR-013 D2）：句柄装配时已将有效模型写入
    // `deps.default_model`，session_start 钩子同源取用（不再回读默认解析链）。
    let bare_default = crate::utils::bare_model(&handle.deps.default_model);
    let emit_broadcast = svc.runtime.session_broadcast();
    let emit_sid = id.clone();
    let emit: SessionEventEmitter = Arc::new(move |event| emit_broadcast(&emit_sid, event));
    let outcome =
        SessionRunHost::run_session_start(handle, &emit, source, bare_default, agent_type).await;
    handle
        .pending_meta
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .extend(outcome.meta_contexts);
    if let Some(msg) = outcome.initial_user_message {
        let broadcast = svc.runtime.session_broadcast();
        broadcast(
            &id,
            &SessionEvent::Notice {
                kind: "session_initial_message".into(),
                text: msg,
                uuid: next_uuid(),
                usage: None,
            },
        );
    }
    Ok(())
}

/// 压缩/切换边界恢复（设计 §4.5 / §5.4）：末条 `compacted` 或 `new_context`
/// notice（血缘序最新者胜）→ payload 反序列化 → 以读盘历史做指纹校验
/// （`CompactionState::from_persisted` / `from_handoff`）→ 写回策略；
/// 无 payload 或指纹不符时保守回退全史现状（宁可多耗 token 不可丢上下文）。
fn restore_compaction_state(handle: &SessionRunHandle) {
    let Some(compaction) = &handle.compaction else {
        return;
    };
    // 末条边界 notice（血缘序最新者胜）：反扫首个 `compacted` / `new_context`。
    enum RestoredBoundary {
        Compacted(PersistedCompaction),
        Handoff(PersistedContextSwitch),
    }
    let found = {
        let session = handle
            .transcript
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        session.items.iter().rev().find_map(|item| {
            if item.item_type != "notice" {
                return None;
            }
            match item.subtype.as_deref() {
                Some("compacted") => notice_payload_text(item)
                    .and_then(|text| serde_json::from_str::<PersistedCompaction>(&text).ok())
                    .map(RestoredBoundary::Compacted),
                Some("new_context") => notice_payload_text(item)
                    .and_then(|text| serde_json::from_str::<PersistedContextSwitch>(&text).ok())
                    .map(RestoredBoundary::Handoff),
                _ => None,
            }
        })
    };
    let Some(found) = found else {
        return;
    };
    let messages = match load_history(
        handle.deps.partition.as_ref(),
        &handle.workspace_path,
        &handle.session_id,
    ) {
        Ok(messages) => messages,
        Err(err) => {
            tracing::warn!(
                session = %handle.session_id,
                error = %err,
                "压缩边界恢复：历史读盘失败，保守回退全史"
            );
            return;
        }
    };
    let (restored, boundary) = match &found {
        RestoredBoundary::Compacted(payload) => (
            CompactionState::from_persisted(payload, &messages),
            payload.boundary,
        ),
        RestoredBoundary::Handoff(payload) => (
            CompactionState::from_handoff(payload, &messages),
            payload.boundary,
        ),
    };
    match restored {
        Some(state) => {
            compaction.restore_state(state);
            tracing::info!(
                session = %handle.session_id,
                boundary,
                kind = match found {
                    RestoredBoundary::Compacted(_) => "compacted",
                    RestoredBoundary::Handoff(_) => "new_context",
                },
                "边界恢复完成"
            );
        }
        None => {
            tracing::warn!(
                session = %handle.session_id,
                boundary,
                "边界指纹校验失败，保守回退全史"
            );
        }
    }
}

/// 窗口契约恢复种子（B 阶段）：反扫末条 `request_context` notice（血缘序最新
/// 者胜）→ 解析登记记录 → 模型匹配当前默认模型时以登记值覆盖装配解析种子
/// （「读本会话最近一次登记的窗口」的重启连续性）；无记录 / 模型不符 / 解析
/// 失败 → 保持装配期解析（现配置为权威）。
///
/// `pub(crate)` 供 session_run e2e 边界测试直接驱动（「模型切换 → 登记变更 →
/// 反扫恢复」跨 run 连续性，B1 roadmap 专项）。
pub(crate) fn restore_window_seed(
    transcript: &Arc<Mutex<ava_harness::transcript::Session>>,
    compaction: &Arc<ava_harness::compaction::CompactionStrategy>,
    bare_default: &str,
) {
    let found = {
        let session = transcript.lock().unwrap_or_else(PoisonError::into_inner);
        session.items.iter().rev().find_map(|item| {
            if item.item_type != "notice" || item.subtype.as_deref() != Some("request_context") {
                return None;
            }
            notice_payload_text(item).and_then(|text| {
                serde_json::from_str::<crate::window_contract::RequestContextRecord>(&text).ok()
            })
        })
    };
    let Some(record) = found else {
        return;
    };
    if record.model == bare_default {
        compaction.set_window_resolution(
            &record.model,
            crate::window_contract::WindowResolution {
                window: record.context_window,
                source: record.source,
            },
        );
        tracing::info!(
            model = %record.model,
            window = record.context_window,
            source = record.source.as_str(),
            "窗口契约恢复种子：以最近一次登记覆盖装配解析"
        );
    }
}

/// reactive 自愈窗口真值恢复（M2）：反扫末条 `window_override` notice（血缘序
/// 最新者胜）→ 解析登记记录 → 模型匹配当前默认模型时回放窗口覆盖（重启后
/// pre-first-run 的分母仍为自愈真值，压缩阈值随派生）；无记录 / 模型不符 /
/// 解析失败 → 保持装配期解析。
fn restore_window_override_seed(
    transcript: &Arc<Mutex<ava_harness::transcript::Session>>,
    compaction: &Arc<ava_harness::compaction::CompactionStrategy>,
    bare_default: &str,
) {
    let found = {
        let session = transcript.lock().unwrap_or_else(PoisonError::into_inner);
        session.items.iter().rev().find_map(|item| {
            if item.item_type != "notice" || item.subtype.as_deref() != Some("window_override") {
                return None;
            }
            notice_payload_text(item).and_then(|text| {
                serde_json::from_str::<ava_harness::compaction::WindowOverrideRecord>(&text).ok()
            })
        })
    };
    let Some(record) = found else {
        return;
    };
    if record.model == bare_default {
        compaction.set_window_override(record.window);
        tracing::info!(
            model = %record.model,
            window = record.window,
            "reactive 自愈窗口恢复种子：以最近一次自愈覆盖装配解析"
        );
    }
}

/// surface 账本恢复（F 阶段）：正序重放全部 `surface_event` notice 的 meter
/// 事件序，复原账本与 Append 游标（观测 = 会话日志的纯投影，重启连续性）；
/// 幂等由 `replay_meter` 内部 guard 保证，无事件旧会话不重放（`sync_appends`
/// cold-start 兜底语义不变）。
fn restore_meter(handle: &SessionRunHandle) {
    let Some(compaction) = &handle.compaction else {
        return;
    };
    let events = {
        let session = handle
            .transcript
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut events = Vec::new();
        for item in &session.items {
            if item.item_type != "notice" || item.subtype.as_deref() != Some("surface_event") {
                continue;
            }
            if let Some(text) = notice_payload_text(item) {
                match serde_json::from_str::<Vec<MeterEvent>>(&text) {
                    Ok(mut batch) => events.append(&mut batch),
                    Err(_) => continue,
                }
            }
        }
        events
    };
    if events.is_empty() {
        return;
    }
    compaction.replay_meter(&events);
}

/// 提取 notice item 的 payload 文本（`message.content[0]` 的 `Text` 块）。
fn notice_payload_text(item: &ava_harness::transcript::TranscriptItem) -> Option<String> {
    let message = item.message.as_ref()?;
    match message.content.first()? {
        TranscriptBlock::Text { text } => Some(text.clone()),
        _ => None,
    }
}

/// 注册表作用域 → 装配作用域（对齐设计 §4.3：TeamMember 成员会话不走句柄
/// 路径，M10d 迁移；防御性归入 GroupChat 同等约束）。
fn map_scope(scope: RegistryScope) -> AssemblyScope {
    match scope {
        RegistryScope::Session => AssemblyScope::Session,
        RegistryScope::TeamMember | RegistryScope::GroupChat => AssemblyScope::GroupChat,
    }
}
