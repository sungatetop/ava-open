//! 会话 run 句柄（设计 `docs/ava-server/design/ava-m10-engine-removal-design.md` §4.1）。
//!
//! 每会话一实例，持有装配依赖与运行时状态（权限判定、审批器、钩子执行器、
//! 交互端口、transcript 句柄、活跃 run 取消令牌），由 [`super::SessionRunHost`]
//! 在 `start_run` / `cancel_run` 时消费；工具元数据由 `start_run` 装配后随
//! `approval_bridge` 传入。测试直构。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicU8;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ava_harness::tools::ports::SessionObserver;
use ava_harness::tools::{Approver, PermissionRequest, ToolMetadata};
use ava_harness::transcript::Session;
use tokio_util::sync::CancellationToken;

use crate::approval::reviewer::{AutoReview, ReviewRecord};
use crate::assembly::interactive::InteractiveDeps;
use crate::assembly::{
    assemble, AssemblyDeps, AssemblyInput, AssemblyOutput, AssemblyScope, ToolInfo, ToolRegistry,
};
use crate::bridges::approval::{ApprovalAuditSink, ApprovalBridge, ApprovalEmitter, ReviewEmitter};
use crate::bridges::transcript::TranscriptBridge;
use crate::sessions::SessionPermissionEngine;
use crate::steering::SteeringQueue;
use crate::subagent::SubagentWiring;
use ava_harness::compaction::CompactionStrategy;

use super::event::SessionEvent;
use super::sink::{track_pending, PendingTable, SessionEventEmitter};
use super::RunInput;

/// turn 级输入来源探针值（方案 §4.4 requireDirectHuman 的判定口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum TurnSource {
    /// 非人类主导（meta 注入 / 编排回合 / 后台唤醒 / butler 派发）。
    NonHuman = 0,
    /// 人类直接主导（用户输入拉起的 run）。
    DirectHuman = 1,
    /// goal 自动续跑轮（`RunSource::Goal`）。
    GoalRound = 2,
}

impl TurnSource {
    /// 由探针原始值解码；未知值一律 fail-closed 为 [`TurnSource::NonHuman`]。
    pub(crate) fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::DirectHuman,
            2 => Self::GoalRound,
            _ => Self::NonHuman,
        }
    }

    /// 读取共享探针当前值（`Relaxed`：仅作同 turn 内的执行时判定）。
    pub(crate) fn of(probe: &AtomicU8) -> Self {
        Self::from_raw(probe.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// 会话 run 句柄（跨 run 存活；字段 pub(crate) 供 host 与测试装配）。
pub(crate) struct SessionRunHandle {
    pub(crate) deps: AssemblyDeps,
    pub(crate) workspace_path: PathBuf,
    pub(crate) session_id: String,
    /// 回合应答智能体显示名（落盘 user item 定格；主智能体 `Some("Ava")`）。
    /// Mutex：`set_agent` 运行时切换（M10c-3）。
    pub(crate) agent_name: Mutex<Option<String>>,
    pub(crate) steering: Option<Arc<SteeringQueue>>,
    pub(crate) permissions: SessionPermissionEngine,
    pub(crate) approver: Arc<dyn Approver>,
    /// 会话钩子执行器（M10c-2；`None` = 未配置/未受信任，钩子链零开销跳过）。
    pub(crate) hooks: Option<Arc<ava_harness::hooks::HookRunner>>,
    /// 交互端口（M10c-2；`None` = 交互工具不替换，builtin 载体保持降级行为）。
    pub(crate) interactive: Option<Arc<InteractiveDeps>>,
    pub(crate) skill: Option<Arc<dyn SessionObserver>>,
    /// skill search 主动发现器（P2；`None` = 关闭，注入路径零开销跳过）。
    pub(crate) skill_search: Option<Arc<crate::skill_search::SkillDiscovery>>,
    pub(crate) subagent: Option<SubagentWiring>,
    /// 注册表作用域（M10c）：goal/workflow/编排运行工具与会话 shell 覆盖门控。
    pub(crate) scope: AssemblyScope,
    /// 状态型提醒总线（M-reminder 提交 2）：plan/swarm/context source 汇集，
    /// `start_run` 组合进 `prepare_step` 钩子，每步 preStep drain。
    pub(crate) reminder_bus: Arc<ava_harness::ReminderBus>,
    /// 快照 slot 投影（H2 对齐 dsh runtime-context）：goal/todo/skills/memory
    /// 同 slot 唯一注入；`start_run` 组合进 `prepare_step` 钩子，且同一实例注入
    /// 压缩策略（折叠 `note_folded` 驱动重建）；`None` = 未装配（测试/子代理场景）。
    pub(crate) runtime_context: Option<Arc<ava_harness::SlotProjector>>,
    /// swarm 模式开关（M-reminder 提交 2）：`/swarm` directive toggle 的会话级
    /// 单元，bus 的 swarm source 读取；再次发送 `/swarm` 解除。
    pub(crate) swarm_mode: Arc<Mutex<bool>>,
    /// 会话 transcript（跨 run 复用，维持血缘链；append 即写盘）。
    pub(crate) transcript: Arc<Mutex<Session>>,
    /// 会话投影驱动器（投影契约 Phase 1）：注册为 transcript append 观察者，
    /// 落盘成功即折叠派生视图并维护水位（`as_of_seq`）；与 transcript 实例
    /// 同生命周期（跨 run 复用同一实例）。消费方：WS `projection_delta` 推送
    /// （handle_assembly 观察者）与 `projection_baseline` 快照读取。
    pub(crate) projection: Arc<Mutex<crate::session_projection::SessionProjectionDriver>>,
    /// 会话级压缩策略（M10b2 接线；`None` = 未启用压缩，边界跨 run 存活）。
    pub(crate) compaction: Option<Arc<CompactionStrategy>>,
    /// 活跃 run 取消令牌（`cancel_run` 置位；run 收尾清理）。
    pub(crate) active: Mutex<Option<CancellationToken>>,
    /// 会话级 run-cancel 共享槽（路径 A 常驻 driver）：主审批桥经
    /// `approval_bridge_shared` 捕获此槽，每次 run 起始写入新 token、`cancel_run`
    /// 置位中止当前 run 的审批等待——与 `active` 同源（取消竞速语义一致），
    /// 但为 `Arc<Mutex<Token>>` 形态供 bridge 跨 run 存活捕获。
    pub(crate) run_cancel: Arc<Mutex<CancellationToken>>,
    /// session_start 钩子 meta 注入段槽（M10c-3）：`run_session_start` 产出后
    /// 存入，下一次 `start_run` 时 drain 并入 `RunInput.meta_contexts`
    /// （「下一 run 全部注入生效」语义）。
    pub(crate) pending_meta: Mutex<Vec<String>>,
    /// 会话绑定智能体提示词（M10c-3；`set_agent` / 恢复绑定写入，跨 run 生效）。
    /// `RunInput.agent_prompt` 显式传入（编排节点回合）时优先。
    pub(crate) agent_prompt: Mutex<Option<String>>,
    /// 工具元数据共享槽（M10c-3）：`start_run` 装配后刷新，子代理父级审批
    /// （`ParentApproval`）与主审批桥共用同一份。
    pub(crate) approval_metadata: Arc<Mutex<HashMap<String, ava_harness::tools::ToolMetadata>>>,
    /// goal 自动续跑模式（M10c-3；轮边界 `prepare_turn` 判定，
    /// `None` = 未启用）。
    pub(crate) goal: Option<Arc<crate::sessions::continuation::GoalFollowUp>>,
    /// turn 级输入来源探针（方案 §4.4 requireDirectHuman 的判定输入）：
    /// `assemble_run` 起始按 [`RunInput::source`] 刷新（User→DirectHuman /
    /// Goal→GoalRound / 其余→NonHuman；每 run 重置），turn 边界（常驻
    /// `claim_next_turn`）与 step 边界（`claim` 取到人类插话）再刷新。
    /// `Arc` 共享给 goal 工具在 `execute` 时读取（执行时校验，非装配时快照）。
    pub(crate) turn_source: Arc<AtomicU8>,
    /// 团队成员 todo 存储路径覆盖（M10d-2）：`Some` 时装配优先使用（保持
    /// 团队工作空间 `.todos/<memberId>.json` 隔离；`None` 走默认派生）。
    pub(crate) todo_store_path: Option<PathBuf>,
    /// 按名激活选集（G7，对齐 pi `setActiveToolsByName` 的会话态持久化）：
    /// `None` = 全集默认面；`Some` 后跨 run 保持——assemble 每次按此选集
    /// `resolve_active`（未知名忽略），而非每次回到全集。变更下次 run 生效
    /// （run 内快照隔离）。
    pub(crate) active_tools: Mutex<Option<Vec<String>>>,
    /// 最近一次装配的注册表（G7 查询面：`active_tool_names` / `all_tools`
    /// 数据源；assemble 成功后刷新）。
    pub(crate) registry: Mutex<Option<Arc<ToolRegistry>>>,
    /// turn 级覆盖槽（第二步装配三拆）：`assemble_run` 起始以本次 `RunInput`
    /// 的覆盖字段写入，turn 边界 `prepare_next_turn`（resident 路径）peek
    /// inbox 拉起条目 → 投递侧表取走覆盖刷新本槽；每请求 `prepare_request`
    /// 读槽与装配期基线（`RequestBaseline`）比对，偏离时产出 `RequestOverride`
    /// （model 同 provider 才生效 + 工具定义面过滤）。
    pub(crate) turn_overrides: Mutex<Option<super::TurnOverrides>>,
    /// 最近一次装配的 system_prompt + 分节 1 锚点（turn 级 agent_prompt 重组合
    /// 的「缓存尾部」来源；`assemble_run` 装配成功后写入，per-step
    /// `refresh_request` 按锚点拆分拼接）。
    pub(crate) prompt_anchor: Mutex<Option<(String, usize)>>,
    /// 强推暂存槽（设计 §三 Force）：忙碌中强推提交时「取消当前 run + 本输入
    /// 暂存于此」，run 收尾（busy 清理后）由宿主拉起新 run 消费（take-once）。
    pub(crate) pending_force: Mutex<Option<RunInput>>,
    /// 强推拉起端口（设计 §三 Force；`register` 时由宿主注入）：run 收尾
    /// （busy 清理后）经此拉起暂存输入重开 run。类型擦除避免句柄 ↔ 宿主
    /// auto-trait（Send/Sync）循环引用。测试直构句柄未注册时为空 → 拉起
    /// 跳过并留痕。
    pub(crate) force_pull_up: OnceLock<super::ForcePullUp>,
    /// 会话级钩子接线（路径 A 常驻 driver）：runner/transcript/emit 均为会话级
    /// 资源，跨 run 复用；per-run 易失状态（pending/injected/terminated）经
    /// [`HookWiring::reset_run`] 在每次 run 装配前重置。惰性构造一次，供常驻
    /// driver 的 `assemble_cycle` 跨 run 复用（测试/未接线场景为空 → per-run）。
    pub(crate) session_wiring: OnceLock<Arc<super::hooks::HookWiring>>,
    /// 会话级审批桥（路径 A 常驻 driver）：metadata 与 run-cancel 均为跨 run
    /// 共享槽，构造一次供常驻 driver 的 hooks 跨 run 复用（测试/未接线为空）。
    pub(crate) session_approval: OnceLock<Arc<ApprovalBridge>>,
    /// 沙箱升级审批下发通道槽（③ 沙箱拒绝升级通道）：`assemble`（emit 可得前）
    /// 构造 [`crate::bridges::approval::HostSandboxEscalator`]，escalate 时从此槽
    /// 读 emitter——槽未填时 fail-closed（审批请求原样丢弃 → Denied）。宿主在
    /// `approval_emitter` 构造后填槽（子代理路径 `ParentApproval.emit` 构造期
    /// 即有，不经槽位）。
    pub(crate) escalation_emit: Arc<OnceLock<ApprovalEmitter>>,
    /// AI 审核装配（Auto 档 Critical 调用的三态裁决；`None` = 未启用）。
    pub(crate) auto_review: Option<Arc<AutoReview>>,
    /// 电脑操作审批目标识别器（ADR-018 D2/D3）：注入审批桥后只读动作降级为
    /// 免审批，并让 `ref` / 窗口标题反查出的应用身份进入审计留痕。
    /// `None` = 未装配（测试 / 非桌面平台），退回逐动作审核。
    pub(crate) cua_targets: Option<ava_computer::CuaApprovalTargets>,
}

impl SessionRunHandle {
    /// 装配一次 harness run（设计 §4.1 步骤 2）：provider 解析 → 工具面 →
    /// 提示词 → LoopConfig/AgentContext（steering 队列与子代理接线随装配备）。
    /// 会话绑定智能体提示词在 `RunInput.agent_prompt` 未显式传入（非 directive
    /// 回合）时生效；装配产出的工具元数据刷新共享槽，供主审批桥与子代理父级
    /// 审批（`ParentApproval`）读同一份（MCP 动态工具面随 run 更新）；注册表
    /// 快照同步刷新（G7 查询面），激活选集（G7）自会话态注入。
    pub(crate) async fn assemble(&self, input: &mut RunInput) -> Result<AssemblyOutput, String> {
        if input.agent_prompt.is_none() {
            input.agent_prompt = self
                .agent_prompt
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
        }
        // 先落局部再进装配（MutexGuard 临时值不可跨 await 存活）。
        let active_tools = self
            .active_tools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // TodoWrite 整表快照事件桥（阶段 D）：主会话面把快照落 transcript
        // `todo_write` notice（事件流权威投影）。团队成员路径覆盖（成员隔离
        // 落盘）不桥接——成员 todo 是独立视图，落主会话流会污染投影。
        let todo_event_sink: Option<ava_toolkit::todo::TodoEventSink> =
            (self.todo_store_path.is_none()).then(|| {
                let transcript = Arc::clone(&self.transcript);
                Arc::new(move |items: &[ava_toolkit::todo::TodoItem]| {
                    let mut t = transcript.lock().unwrap_or_else(PoisonError::into_inner);
                    let payload = serde_json::to_string(items).unwrap_or_default();
                    let _ = t.append_notice(
                        &ava_harness::transcript::next_uuid(),
                        "todo_write",
                        &payload,
                    );
                }) as ava_toolkit::todo::TodoEventSink
            });
        let output = assemble(
            &self.deps,
            AssemblyInput {
                workspace_path: self.workspace_path.clone(),
                session_id: Some(self.session_id.clone()),
                model: input.model.clone(),
                reasoning_effort: input.reasoning_effort,
                agent_prompt: input.agent_prompt.clone(),
                subagent: self.subagent.clone(),
                steering: self.steering.clone(),
                scope: self.scope,
                todo_store_path: self.todo_store_path.clone(),
                todo_event_sink,
                turn_probe: Some(Arc::clone(&self.turn_source)),
                active_tools,
                allowed_tools: None,
                excluded_tools: std::collections::HashSet::new(),
                // 透传 RunInput 的模式（缺省 Always：主会话面发现式装配默认
                // 开启，Off 为逃生舱，见设计文档 §3.1）。
                tool_search_mode: input.tool_search_mode,
                // 档位 → 沙箱模式联动：`Full` 档「完全放行」贯穿到执行层
                // （直通执行），其余档位沿用静态沙箱设置。
                exec_mode_source: Some(Arc::new(crate::sessions::TierExecModeSource::new(
                    Arc::clone(&self.permissions.state),
                    ava_toolkit::sandbox::sandbox_exec_mode(),
                ))),
                // 沙箱拒绝升级通道：宿主升级器（审批卡下发槽位桥接 emit），
                // 拒绝命令经审批 → allowed-once 直通重放。
                shell_escalator: Some(Arc::new(
                    crate::bridges::approval::HostSandboxEscalator::new(
                        Arc::clone(&self.approver),
                        Arc::clone(&self.escalation_emit),
                        Arc::clone(&self.run_cancel),
                    ),
                )),
            },
        )
        .await?;
        *self.registry.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::clone(&output.registry));
        *self
            .approval_metadata
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = output.metadata.clone();
        Ok(output)
    }

    /// run 写桥（跨 run 复用同一 transcript 血缘链；agent_name 为 run 起点快照，
    /// `set_agent` 的切换自下一 run 生效）。
    pub(crate) fn bridge(&self) -> TranscriptBridge {
        let agent_name = self
            .agent_name
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        TranscriptBridge::shared(Arc::clone(&self.transcript), agent_name)
    }

    /// 审批发射器：`PermissionRequest` → `PermissionRequired` 领域事件 →
    /// pending 登记（广播前）→ 会话广播。
    pub(crate) fn approval_emitter(
        &self,
        pending: &Arc<PendingTable>,
        broadcast: &super::SessionBroadcast,
    ) -> ApprovalEmitter {
        let pending = Arc::clone(pending);
        let broadcast = Arc::clone(broadcast);
        let session_id = self.session_id.clone();
        Arc::new(move |request: &PermissionRequest| {
            let event = SessionEvent::PermissionRequired {
                request: request.clone(),
            };
            track_pending(&pending, &session_id, &event);
            broadcast(&session_id, &event);
        })
    }

    /// 审批桥（设计 §4.1 步骤 2 hooks 链的审批环节；plan gate M10c 接入）。
    /// 工具元数据侧表由 `start_run` 装配后传入（`AssemblyOutput::metadata`）；
    /// `audit` 为审批审计落盘通道（asked/decided 成对，None = 不落）。
    pub(crate) fn approval_bridge(
        &self,
        metadata: HashMap<String, ToolMetadata>,
        cancel: CancellationToken,
        emit: ApprovalEmitter,
        audit: Option<ApprovalAuditSink>,
        review_emit: ReviewEmitter,
    ) -> Arc<ApprovalBridge> {
        let bridge = ApprovalBridge::new(
            self.permissions.clone(),
            metadata,
            Arc::clone(&self.approver),
            cancel,
            emit,
        );
        Arc::new(self.wire_review(bridge, audit, review_emit))
    }

    /// 审批桥的审核/审计接线（AI 审核器 + 审核结果下发 + 审计落盘）。
    fn wire_review(
        &self,
        bridge: ApprovalBridge,
        audit: Option<ApprovalAuditSink>,
        review_emit: ReviewEmitter,
    ) -> ApprovalBridge {
        let bridge = match audit {
            Some(audit) => bridge.with_audit(audit),
            None => bridge,
        };
        let bridge = match &self.auto_review {
            Some(auto_review) => bridge.with_auto_review(Arc::clone(auto_review)),
            None => bridge,
        };
        // 电脑操作目标识别（ADR-018 D2/D3）：唯一收口点，主/共享两条桥同源注入。
        let bridge = match &self.cua_targets {
            Some(targets) => bridge.with_cua_targets(targets.clone()),
            None => bridge,
        };
        bridge.with_review_emit(review_emit)
    }

    /// 会话级审批桥（路径 A 常驻 driver）：metadata 与 run-cancel 均为跨 run
    /// 存活的共享槽——`assemble` 每次 run 刷新 `approval_metadata`（bridge 每次
    /// `handle` 读当前值，工具面变化自动生效）；run-cancel 槽每次 run 起始由
    /// 装配方写入新 token，`cancel_run` 置位中止当前 run 的审批等待。bridge 仅
    /// 需构造一次，供常驻 driver 的 hooks 跨 run 复用。
    pub(crate) fn approval_bridge_shared(
        &self,
        emit: ApprovalEmitter,
        audit: Option<ApprovalAuditSink>,
        review_emit: ReviewEmitter,
    ) -> Arc<ApprovalBridge> {
        let bridge = ApprovalBridge::shared(
            self.permissions.clone(),
            Arc::clone(&self.approval_metadata),
            Arc::clone(&self.approver),
            Arc::clone(&self.run_cancel),
            emit,
        );
        Arc::new(self.wire_review(bridge, audit, review_emit))
    }

    /// 会话级钩子接线（路径 A 常驻 driver）：跨 run 复用同一 `HookWiring` 实例
    /// （runner/transcript/emit 会话级资源），每次 run 装配前经
    /// [`HookWiring::reset_run`] 重置 per-run 易失状态。惰性构造一次。
    pub(crate) fn session_wiring(
        &self,
        emit: SessionEventEmitter,
    ) -> Arc<super::hooks::HookWiring> {
        self.session_wiring
            .get_or_init(|| {
                super::hooks::HookWiring::new(
                    self.hooks.clone(),
                    Arc::clone(&self.transcript),
                    emit,
                )
            })
            .clone()
    }

    /// 会话级审批桥（惰性构造一次，跨 run 复用）：与 [`Self::approval_bridge_shared`]
    /// 同源，但缓存到会话句柄供常驻 driver 的 hooks 跨 run 复用。
    pub(crate) fn session_approval(
        &self,
        emit: ApprovalEmitter,
        audit: Option<ApprovalAuditSink>,
        review_emit: ReviewEmitter,
    ) -> Arc<ApprovalBridge> {
        self.session_approval
            .get_or_init(|| self.approval_bridge_shared(emit, audit, review_emit))
            .clone()
    }

    /// AI 审核结果发射器：`ReviewRecord` → `ApprovalAutoReviewed` 领域事件 →
    /// 会话广播（仅展示，无 pending 登记：审核结果不阻塞审批流）。
    pub(crate) fn approval_review_emitter(
        &self,
        broadcast: &super::SessionBroadcast,
    ) -> ReviewEmitter {
        let broadcast = Arc::clone(broadcast);
        let session_id = self.session_id.clone();
        Arc::new(move |record: &ReviewRecord| {
            broadcast(
                &session_id,
                &SessionEvent::ApprovalAutoReviewed {
                    tool_call_id: record.tool_call_id.clone(),
                    tool_name: record.tool_name.clone(),
                    decision: record.decision.clone(),
                    risk: record.risk.clone(),
                    reason: record.reason.clone(),
                    latency_ms: record.latency_ms,
                },
            );
        })
    }

    /// 按名切换激活集（G7，对齐 pi `setActiveToolsByName`）：跨 run 持久于
    /// 会话态，下次 `assemble` 以该选集 `resolve_active`（未知名忽略，对齐
    /// pi「Only tools in the registry can be enabled」），system prompt 工具
    /// 分节随激活集在装配时重建；变更下次 run 生效（run 内快照隔离）。
    /// 空选集 = 清空工具面（pi 同语义）。
    #[allow(dead_code)] // G7 API：sessions/HTTP 接线时消费
    pub(crate) fn set_active_tools(&self, names: Vec<String>) {
        *self
            .active_tools
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(names);
    }

    /// 当前有效激活名集（对齐 pi `getActiveToolNames`）：以最近装配的注册表
    /// 解析（未知名剔除、注册表序）；`None` 选集 = 注册表全集。注册表未装配
    /// 时返回已存储的原始选集（选集也未设置则为空）。
    #[allow(dead_code)] // G7 API：sessions/HTTP 接线时消费
    pub(crate) fn active_tool_names(&self) -> Vec<String> {
        let stored = self
            .active_tools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let registry = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match registry {
            Some(registry) => registry
                .resolve_active(stored.as_deref(), None, &HashSet::new())
                .iter()
                .map(|tool| tool.definition().name)
                .collect(),
            None => stored.unwrap_or_default(),
        }
    }

    /// 全量注册面查询（对齐 pi `getAllTools`；不受激活/门控约束）。
    #[allow(dead_code)] // G7 API：sessions/HTTP 接线时消费
    pub(crate) fn all_tools(&self) -> Vec<ToolInfo> {
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|registry| registry.tool_infos())
            .unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "handle_tests.rs"]
mod tests;
