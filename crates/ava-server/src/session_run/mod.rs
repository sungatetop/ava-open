//! 会话 run 宿主（设计 `docs/ava-server/design/ava-m10-engine-removal-design.md` §4.1）。
//!
//! M10b 的 run 编排层：每会话一个 [`SessionRunHandle`]（装配依赖快照），每次
//! [`SessionRunHost::start_run`] 装配 LoopConfig/AgentContext，由复合事件汇
//! [`sink`] 把 harness `AgentEvent` 流映射为 [`SessionEvent`]（transcript
//! 落盘 + WS 广播 + 子代理合成 + 技能观察）。
//!
//! M10b 阶段本模块尚未接入 sessions 主链路（M10c 切换）；集成测试直接驱动
//! `start_run` / `cancel_run` 验证事件序列与落盘。

pub(crate) mod changes;
mod compaction;
mod driver;
mod event;
mod handle;
mod hooks;
mod listeners;
pub(crate) mod queue_journal;
pub(crate) mod reminders;
pub mod resident;
pub mod sink;

#[cfg(test)]
#[path = "e2e_tests.rs"]
mod e2e_tests;

#[cfg(test)]
#[path = "overrides_tests.rs"]
mod overrides_tests;

pub use event::{ContextEntry, ContextUsage, PresentedFileRef, SessionEvent, UsageSnapshot};
pub(crate) use handle::{SessionRunHandle, TurnSource};
pub use sink::{clear_pending, track_pending, PendingTable, SessionEventEmitter};
// 改动摘要存储与限额（deliverables 一期；sessions / routes / app_settings 消费）。
pub use changes::{ChangesLimits, ChangesStore, WorkspaceChangesSummary};

// 压缩装配（M10c-3 句柄装配路径使用；模块内私有，经此 re-export）。
pub(crate) use compaction::{build_strategy, CompactionSetup};

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ava_harness::hooks::{
    NextTurn, PrepareNextTurn, PrepareRequest, RequestOverride, RequestPreparation, RunBoundary,
    RunBoundaryHook, TurnSnapshot,
};
use ava_harness::message::{AgentMessage, AssistantMessage, StopReason, UserMessage};
use ava_harness::tool::AgentTool;
use ava_harness::tools::wrap_system_reminder;
use ava_harness::transcript::next_uuid;
use ava_harness::{
    AgentContext, AgentEvent, AgentToolResult, Inbox, LoopConfig, ResolvedModel, ToolFailure,
    ToolProgressFn, TurnReason,
};
use ava_providers::{InputContentBlock, ReasoningEffort, ToolCall, ToolDefinition};
use ava_telemetry::SessionTraceAnchor;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::assembly::interactive::{replace_in_context, InteractiveNotify};
use crate::assembly::recompose_section1;
use crate::sessions::continuation::goal_round_run_input;
use crate::sessions::BusyKind;
use ava_harness::compaction::{
    append_context_switch_notice, estimate_overhead, parse_input_limit_from_error,
    WindowOverrideRecord,
};

use hooks::{HookWiring, SessionStartHooksOutcome};
use sink::{RunScope, RunSink, RunSinkCtx};

/// run 来源（`turn_start.source`）：常规用户消息 / meta 内部触发 / goal 续跑
/// 轮（独立请求序列）/ butler 总管家投递（自身常驻 run / 派发 worker run）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunSource {
    #[default]
    User,
    Meta,
    /// goal 自动续跑轮：idle 收尾后拉起的独立请求序列（对齐 dsh
    /// `startsRequestSeries`），主输入为带 goal source 的 `<goal_round>` 用户
    /// 消息（rounds_started 由 fold 据此派生，对齐 dsh goal 来源消息口径）。
    Goal,
    /// butler 自身 run：心跳巡检/晨报组装等非用户对话投递（用户在 butler
    /// 会话手打的 run 仍为 [`RunSource::User`]，审计可区分；设计
    /// `docs/design/ava-super-agent-butler-design.md` §5.1）。
    Butler,
    /// butler 派发：butler 经派发工具向 worker（普通会话）投递的 run。
    Delegated,
    /// 手动重试末轮（对齐 dsh manual continuation）：末轮以可重试错误收尾后，
    /// 不注入用户输入、不产生新提问，模型面由 `rewind_leaf` 收窄到末条用户
    /// 消息后继续推理。
    Retry,
}

impl RunSource {
    pub fn as_str(self) -> &'static str {
        match self {
            RunSource::User => "user",
            RunSource::Meta => "meta",
            RunSource::Goal => "goal",
            RunSource::Butler => "butler",
            RunSource::Delegated => "delegated",
            RunSource::Retry => "retry",
        }
    }
}

/// 会话事件广播端口：(session_id, event)。M10b 注入式闭包；M10c 换
/// `broadcast::Sender<SessionEvent>` 后由适配层实现同一签名。
pub type SessionBroadcast = Arc<dyn Fn(&str, &SessionEvent) + Send + Sync>;

/// 强推拉起端口（设计 §三 Force；`register` 时由宿主注入）：暂存输入 → 宿主
/// 重开 run 消费。类型擦除避免句柄持有 `Weak<SessionRunHost>` 引发句柄 ↔ 宿主
/// auto-trait（Send/Sync）循环引用（rustc 求解器非归纳，报 cannot satisfy）；
/// 对齐 [`SessionBroadcast`] / TraceAnchorResolver 端口先例。
pub(crate) type ForcePullUp =
    Arc<dyn Fn(RunInput) -> BoxFuture<'static, Result<StartOutcome, String>> + Send + Sync>;

/// 一次 run 的输入。外围消费方（编排节点回合 / 团队成员回合）经扩展字段
/// 下发运行时覆盖（M10d-2）；常规链路用 [`RunInput::default`] 起步逐字段赋值。
#[derive(Default)]
pub struct RunInput {
    /// 主输入内容块（文本 + 附件；meta run 不注入）。
    pub content: Vec<InputContentBlock>,
    /// 排队条目溯源 id（`UserMessage::queue_id`）：常驻 driver 从 follow-up
    /// 分区拉取排队用户消息时透传条目 id，使 sink 的 `input_injected` journal
    /// 配对与 `InputInjected` 事件同源（`None` = 常规直接提交，无排队溯源）。
    pub queue_id: Option<String>,
    /// 随行型 meta 注入段（mention / 页面上下文 / 媒体说明 / 钩子 contexts /
    /// 技能发现）：user run 逐条以 `<system-reminder>` 包裹的 meta user 消息
    /// 落盘并入上下文（对齐 claude-code isMeta；永不去重）；meta run 逐条构成
    /// prompts。
    pub meta_contexts: Vec<String>,
    /// 运行时模型覆盖（`provider:model` 或裸名）；`None` 用会话默认。
    pub model: Option<String>,
    /// 会话级思考强度覆盖（对话输入区选择，对齐 dsh）：`None` 用模型 caps
    /// 配置；`Some(off)` 显式关思考，`Some(low|high|max)` 开启并指定力度，
    /// 装配时以最高优先级写入 `LoopConfig.reasoning_effort`。
    pub reasoning_effort: Option<ReasoningEffort>,
    /// agent 绑定提示词覆盖；`None` 用会话当前 agent。
    pub agent_prompt: Option<String>,
    pub source: RunSource,
    /// 采样温度覆盖（编排节点级）；`None` 用 provider/模型默认。
    pub temperature: Option<f32>,
    /// 最大输出 token 覆盖；`None` 用装配默认。
    pub max_output_tokens: Option<u32>,
    /// 工具白名单：`Some(list)` 仅保留 list 内工具（语义路由/Loop 判定全禁
    /// 用空列表）；`None` 不做白名单收敛（黑名单/`mcp_servers` 仍生效）。
    pub tool_allowlist: Option<Vec<String>>,
    /// 工具黑名单（默认面收敛）：装配后剔除名单内工具（编排域高危工具）。
    pub blocked_tools: Vec<String>,
    /// MCP server 白名单：`Some(list)` 收敛 MCP 面（仅保留列出 server 的
    /// `mcp__<server>__*` 工具）；`None` 不限制。
    pub mcp_servers: Option<Vec<String>>,
    /// 结构化输出工具参数 schema（编排 Agent 节点声明输出非空时）：装配后
    /// 追加合成工具 [`OUTPUT_TOOL_NAME`]，模型经工具调用提交结构化输出，
    /// 调用参数由消费方从 `ToolStarted` 事件捕获。`None` = 无输出工具。
    pub output_tool: Option<serde_json::Value>,
    /// 工具搜索模式（发现式装配开关，`SessionRunHandle::assemble` 透传
    /// `AssemblyInput`）：缺省 `Always`（core/MCP 直出 + 发现回注，对齐
    /// claude-code tst）；`Off` 为逃生舱（全量直出等价历史行为）。
    pub tool_search_mode: crate::assembly::ToolSearchMode,
    /// 强推（设计 §三 Force）：忙碌裁决分支消费——取消当前 run + 本输入暂存
    /// 句柄 `pending_force` 槽，run 收尾（busy 清理后）由宿主拉起新 run 消费；
    /// 空闲时等价常规提交（直接开 run）。
    pub force: bool,
    /// goal 续跑轮预留（`source == RunSource::Goal` 时必填）：goal_id + 预留
    /// round。装配时登记到 bridge 落盘槽——主输入 user item 落盘带
    /// `TranscriptSource::Goal`（落盘即准入，rounds_started 由 fold 派生精确
    /// +1）；run 未开跑/装配失败则预留作废，不落盘不跳号。
    pub goal_round: Option<GoalRoundInput>,
}

/// goal 续跑轮预留（对齐 dsh goal-round-driver 预留/准入栅栏）：拉起前由
/// [`crate::sessions::continuation`] 判定产出（`round = rounds_started + 1`），
/// run 实际开跑才落消息事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRoundInput {
    /// 目标 id（`goal-<uuid>`）。
    pub goal_id: String,
    /// 预留轮次号（`rounds_started + 1`）。
    pub round: u32,
}

/// `start_run` 结果：新 run 启动 or 忙碌中作为 steering 插话入队
/// （对齐 codex `TurnInputSubmission` 的 `Started / Steered`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    /// 入队成功，携带条目 id（`InputQueued` 事件同源，撤回/编辑定位用）。
    Queued {
        item_id: String,
    },
    /// 强推受理（设计 §三 Force）：当前 run 已取消、输入暂存待拉起——run 收尾
    /// 后宿主自动开新 run 消费（不发 `InputQueued`：无队列条目，非插话语义）。
    Forced,
}

/// 单次 run 的装配产物（`start_run` / 常驻 driver 的
/// [`SessionRunHost::run_resident_once`] 经 [`SessionRunHost::assemble_run`]
/// 装配后消费）。字段与「装配 → 运行」边界对齐：装配（步骤 1.5–5）与运行/
/// 终态编排（步骤 6）解耦——每次 run 边界重新装配同一形态（方向 A：装配
/// 下沉 step 级收敛单层循环）。
pub(crate) struct AssembledRun {
    /// 本轮起始消息（meta 注入段 + 主输入）。
    prompts: Vec<AgentMessage>,
    /// 本轮起始上下文（水合 + 工具面 + 提示词）。
    context: AgentContext,
    /// 已定型循环配置（含全部业务钩子：审批/压缩/goal/reminder/slot）。
    config: LoopConfig,
    /// 本轮取消令牌（run 级；`cancel_run` 置位中止本轮）。
    cancel: CancellationToken,
    /// 已解析模型产物（`llm` 流、视觉门控与模型名同源；门面入参直传
    /// `resolved`，不重新推断）。
    resolved: ResolvedModel,
    /// 本轮复合事件汇（transcript 落盘 + WS 广播 + 子代理合成 + 技能观察）。
    sink: Arc<RunSink>,
}

/// spawned run task 的清理兜底：忙碌表移除与活跃令牌清空原在 task 末尾执行，
/// run 内 panic（如工具实现缺陷）unwind 时不会执行——会话将永久占用（busy
/// 残留 → interrupt 失效、插话永不消费）。Drop 保证正常返回与 panic 两条
/// 路径清理等价。
struct RunCleanupGuard {
    busy: Arc<Mutex<HashMap<String, BusyKind>>>,
    handle: Arc<SessionRunHandle>,
    sid: String,
}

impl Drop for RunCleanupGuard {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.sid);
        *self
            .handle
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// 合成错误进流终态（run panic / loop 前置失败路径）：MessageEnd(error) →
/// TurnEnd → AgentEnd，前端据此解锁运行态（对齐 harness 错误路径事件序；
/// turn=0 表示无 turn 启动，reason=Error 驱动 sink 终态投影）。
fn emit_model_error_terminal(sink: &Arc<RunSink>, model: &str, error_message: String) {
    let emit = sink.sink();
    let message = AgentMessage::Assistant(AssistantMessage {
        stop_reason: StopReason::Error,
        error_message: Some(error_message),
        ..AssistantMessage::empty(model.to_string())
    });
    emit(AgentEvent::MessageEnd { message });
    emit(AgentEvent::TurnEnd {
        turn: 0,
        reason: TurnReason::Error,
    });
    emit(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Error,
    });
    // run 作用域闭合（常驻复用 sink：作用域轮换按 run 边界推进，错误终态
    // 路径同样收口，避免下一 run 沿用残留投影）。
    sink.close_run();
}

/// 常驻 claim 元数据：弹出条目定位 + journal 配对 id。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullUpClaim {
    /// 弹出条目 id：follow_up 单条 `Some`（deliver 投递侧表覆盖合并定位）；
    /// steering 批量 `None`（通知类条目无覆盖字段，无需侧表合并）。
    pub(crate) entry_id: Option<String>,
    /// journal 配对 ids（`record_injected` 配对移除 queued journal，重启不
    /// 复活）：journaled 条目（busy 排队/重启重建）携带自身 id；空闲直投与
    /// steering 通知类为空或全收（通知类 id 无 queued 记录，配对重放为无害
    /// no-op）。
    pub(crate) journal_ids: Vec<String>,
}

/// run 收尾 pull-up 输入裁定（G3 滞留竞态闭合）：follow_up 优先（排队用户
/// 消息 → 常规 user run 主输入）；否则 steering 滞留条目（通知/插话 → meta
/// run，文本并入 meta 注入段——通知以 meta user 消息落盘，前端不渲染为
/// 用户气泡，闭合 `<task-notification>` 以"我"气泡渲染的现象）。附件完整
/// 块仅在 follow_up 主输入路径保留（steering 通知为纯文本，join 保留标签）。
/// 返回 (拉起输入, claim)：journaled 条目（busy 排队/重启重建）携带
/// `queue_id` 注入溯源并经 `record_injected` 与 queued journal 配对移除；
/// 空闲直投条目（journaled=false）不产生排队溯源（对齐 `RunInput::queue_id`
/// 的「None = 常规直接提交」语义）。**source 基线为 User/Meta**：deliver 投递
/// 路径的完整 source（Retry/Delegated/Butler 等）存于 resident 侧表，由外层
/// 循环按 `claim.entry_id` 合并恢复（`RunInput::apply_overrides`）。常驻
/// driver 外层循环（`claim_next_run`）复用同一裁定。
pub(crate) fn take_pull_up_input(
    queue: &crate::steering::SteeringQueue,
) -> Option<(RunInput, PullUpClaim)> {
    if let Some(entry) = queue.pop_follow_up_entry() {
        let journal_ids = entry
            .journaled
            .then(|| entry.id.clone())
            .into_iter()
            .collect();
        return Some((
            RunInput {
                content: entry.message.content,
                source: RunSource::User,
                queue_id: entry.journaled.then(|| entry.id.clone()),
                ..Default::default()
            },
            PullUpClaim {
                entry_id: Some(entry.id),
                journal_ids,
            },
        ));
    }
    let entries = queue.take_steering_entries();
    if entries.is_empty() {
        return None;
    }
    let texts = entries
        .iter()
        .map(|e| e.message.text_of())
        .collect::<Vec<_>>()
        .join("\n\n");
    let journal_ids = entries.into_iter().map(|e| e.id).collect();
    Some((
        RunInput {
            meta_contexts: vec![texts],
            source: RunSource::Meta,
            ..Default::default()
        },
        PullUpClaim {
            entry_id: None,
            journal_ids,
        },
    ))
}

/// goal 续跑轮拉起（run 收尾 pull-up 的队列空分支消费）：判定 → 构造 Goal
/// run 输入 → 拉起端口消费。`Yield` / 端口未注入 / 拉起失败均让行——预留
/// 作废不落盘不跳号（run 未开跑即未准入，下次 idle 重新判定）。常驻 driver
/// 路径不走本函数：`claim_next_run` 直接构造输入交外层循环。
async fn pull_goal_round(handle: &Arc<SessionRunHandle>, sid: &str) {
    let Some(goal) = &handle.goal else {
        return;
    };
    let decision = goal.decide_pull_after_run();
    let Some(input) = goal_round_run_input(&decision) else {
        return;
    };
    match handle.force_pull_up.get() {
        Some(pull_up) => {
            if let Err(error) = pull_up(input).await {
                tracing::warn!(session_id = %sid, error = %error, "goal 续跑轮拉起新 run 失败");
            }
        }
        None => {
            tracing::warn!(session_id = %sid, "强推拉起端口未注入，goal 续跑轮未拉起");
        }
    }
}

/// 常驻 run reactive 自愈（镜像 per-run spawn 块自愈逻辑，`run_resident_once`
/// 消费）：sink 已写窗口覆盖 + 溢出闩并吞掉首段终态（pending 待办），此处
/// take 后手动压缩（边界模型，持久上下文不动）→ 弹出错误 assistant 消息续跑
/// （`run_agent_loop_continue` 要求末条非 assistant）。续跑走同一 sink
/// （turn_started 已置位，不重发 turn_start）；续跑收尾 `AgentEnd` 由内核
/// 发射（记忆触发经 `on_run_boundary` 钩子，不重复）。残留兜底（最多一次
/// 自愈）：续跑仍 prompt_too_long → sink 再次挂起并吞终态 → 合成显式错误
/// 终态，文本不含 prompt_too_long 关键词，避免 sink 错误路径再次拦截进静默
/// 分支（终态丢失）。
async fn resident_self_heal(
    handle: &Arc<SessionRunHandle>,
    sink: &Arc<RunSink>,
    config: &LoopConfig,
    context: &mut AgentContext,
    cancel: &CancellationToken,
    resolved: &ResolvedModel,
) {
    let Some(compaction) = &handle.compaction else {
        return;
    };
    let Some(message) = sink.take_pending_self_heal() else {
        return;
    };
    let Some(limit) = parse_input_limit_from_error(&message, compaction.output_reserve()) else {
        return;
    };
    compaction.set_window_override(limit);
    // 自愈审计落盘（M2）：恢复期反扫回放，重启后分母仍为真值。
    sink.ctx.bridge.append_audit(
        "window_override",
        &serde_json::to_string(&WindowOverrideRecord {
            model: crate::utils::bare_model(&config.model).to_string(),
            window: limit,
        })
        .unwrap_or_default(),
    );
    if matches!(context.messages.last(), Some(AgentMessage::Assistant(_))) {
        context.messages.pop();
    }
    let _ = compaction.compact_now(&context.messages).await;
    let _ = driver::run_continue_loop(driver::ContinueRun {
        handle,
        context,
        config,
        cancel,
        resolved,
        sink: Arc::clone(sink),
    })
    .await;
    if sink.take_pending_self_heal().is_some() {
        emit_model_error_terminal(
            sink,
            &config.model,
            "上下文窗口自愈未收敛，仍超出模型上下文限制".to_string(),
        );
    }
}

/// `RunInput` 的非 content 覆盖字段（turn 级覆盖槽形态）：随投递条目暂存
/// （[`SessionResident::deliver`] 侧表），内核 turn 边界消费条目
/// （[`resident::ResidentInbox`] `claim_next_turn`）时刷新槽值；
/// `prepare_request`（[`refresh_request`]）读槽与装配期基线比对产出
/// per-step 请求覆写。与 `RunInput` 字段对齐；`content` 走 follow-up 分区主
/// 输入、`queue_id` 由装配端口按条目 id 透传，均不在此列。
#[derive(Clone, Default)]
pub(crate) struct TurnOverrides {
    pub(crate) meta_contexts: Vec<String>,
    pub(crate) model: Option<String>,
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    pub(crate) agent_prompt: Option<String>,
    pub(crate) source: RunSource,
    pub(crate) temperature: Option<f32>,
    pub(crate) max_output_tokens: Option<u32>,
    pub(crate) tool_allowlist: Option<Vec<String>>,
    pub(crate) blocked_tools: Vec<String>,
    pub(crate) mcp_servers: Option<Vec<String>>,
    pub(crate) output_tool: Option<serde_json::Value>,
    pub(crate) tool_search_mode: crate::assembly::ToolSearchMode,
    pub(crate) force: bool,
}

impl TurnOverrides {
    /// 从 `RunInput` 提取覆盖字段（幂等；`content`/`queue_id` 走主输入路径）。
    pub(crate) fn from_input(input: &RunInput) -> Self {
        Self {
            meta_contexts: input.meta_contexts.clone(),
            model: input.model.clone(),
            reasoning_effort: input.reasoning_effort,
            agent_prompt: input.agent_prompt.clone(),
            source: input.source,
            temperature: input.temperature,
            max_output_tokens: input.max_output_tokens,
            tool_allowlist: input.tool_allowlist.clone(),
            blocked_tools: input.blocked_tools.clone(),
            mcp_servers: input.mcp_servers.clone(),
            output_tool: input.output_tool.clone(),
            tool_search_mode: input.tool_search_mode,
            force: input.force,
        }
    }

    /// 合并到基础 `RunInput`（覆盖字段就地覆盖；`content` 由调用方主输入路径
    /// 提供，`None`/空默认不覆盖）。
    pub(crate) fn apply(self, mut input: RunInput) -> RunInput {
        input.meta_contexts = self.meta_contexts;
        input.model = self.model;
        input.reasoning_effort = self.reasoning_effort;
        input.agent_prompt = self.agent_prompt;
        input.source = self.source;
        input.temperature = self.temperature;
        input.max_output_tokens = self.max_output_tokens;
        input.tool_allowlist = self.tool_allowlist;
        input.blocked_tools = self.blocked_tools;
        input.mcp_servers = self.mcp_servers;
        input.output_tool = self.output_tool;
        input.tool_search_mode = self.tool_search_mode;
        input.force = self.force;
        input
    }
}

/// 装配期请求基线（第二步装配三拆，per-step refresh 比对锚点）：记录装配已
/// 消费的 model / 工具面覆盖 / 参数面 / 生效 agent_prompt 与命中 provider。
/// turn 覆盖槽与基线一致 → `prepare_request` 零开销跳过（首 turn 装配已消费
/// 同源覆盖）；偏离时才产出覆写。
#[derive(Clone)]
struct RequestBaseline {
    /// 装配命中的 provider 名（model 覆写仅同 provider 生效——流实例绑定
    /// 装配期 provider，跨 provider 换模型会发错 client，等下次 run）。
    provider_name: String,
    /// 装配期输入的模型覆盖（原始形态：`None` / 裸名 / `provider:model`）。
    model_input: Option<String>,
    allowlist: Option<Vec<String>>,
    blocked: Vec<String>,
    mcp_servers: Option<Vec<String>>,
    /// 装配期生效的 agent_prompt（handle 会话默认已合并进 input）。
    agent_prompt: Option<String>,
    /// 装配期参数覆盖（input 覆盖字段；None = 使用模型 caps/默认档位）。
    temperature: Option<f32>,
    reasoning_effort: Option<ReasoningEffort>,
    max_output_tokens: Option<u32>,
    /// 装配期输出工具 / 工具搜索模式（定义面覆写无执行实例支撑，变更仅下次
    /// run 装配生效，per-step refresh 留痕）。
    output_tool: Option<serde_json::Value>,
    tool_search_mode: crate::assembly::ToolSearchMode,
}

impl RequestBaseline {
    fn from_slot(slot: &TurnOverrides, provider_name: &str) -> Self {
        Self {
            provider_name: provider_name.to_string(),
            model_input: slot.model.clone(),
            allowlist: slot.tool_allowlist.clone(),
            blocked: slot.blocked_tools.clone(),
            mcp_servers: slot.mcp_servers.clone(),
            agent_prompt: slot.agent_prompt.clone(),
            temperature: slot.temperature,
            reasoning_effort: slot.reasoning_effort,
            max_output_tokens: slot.max_output_tokens,
            output_tool: slot.output_tool.clone(),
            tool_search_mode: slot.tool_search_mode,
        }
    }
}

/// per-step 请求刷新（第二步装配三拆）：比对 turn 覆盖槽与装配期基线，覆盖
/// 偏离时产出 [`RequestOverride`]——model 覆写仅同 provider 生效（解析后比对
/// provider 名，跨 provider debug 留痕等下次 run）；工具定义面按槽过滤（镜像
/// `apply_tool_face` 三重过滤）；参数面（temperature / reasoning_effort /
/// max_tokens）槽驱动（槽非 None 且偏离才产出，槽回退自然撤销）；agent_prompt
/// 偏离按「分节 1 插值 + 缓存尾部」重组合 system_prompt（环境/工具分节与装配
/// 期同源；插值失败 fail-open 保留装配期提示词）；output_tool / tool_search_mode
/// 无执行实例支撑，变更仅下次 run 装配生效（留痕）。一致 → `None` 零开销跳过。
fn refresh_request(
    handle: &SessionRunHandle,
    baseline: &RequestBaseline,
    prep: RequestPreparation,
    router: &Mutex<crate::providers::router::ProviderRouter>,
    default_model: &str,
) -> Option<RequestOverride> {
    let slot = handle
        .turn_overrides
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    // model 覆盖：与装配期输入偏离时解析目标 provider（同 provider 才 apply，
    // bare 名形态进 `RequestOverride.model`）。
    let mut model_override = None;
    if slot.model != baseline.model_input {
        match crate::assembly::provider::resolve(
            router,
            Some(&crate::providers::router::ProviderRouter::partition_key(
                &handle.deps.partition,
            )),
            default_model,
            slot.model.as_deref(),
        ) {
            Ok(resolved) if resolved.provider_name == baseline.provider_name => {
                // 窗口契约 turn 级种子（B）：turn 续轮不重新装配，run 级种子
                // 只覆盖装配期模型——模型覆写生效点就地重种子（显式配置 >
                // 静态表 > 默认），兜底 register_window 才能以正确分母登记
                // 变更。口径对齐 assemble_run 步骤 2.1 / 子代理种子。
                if let Some(compaction) = &handle.compaction {
                    let explicit = resolved
                        .capabilities
                        .as_ref()
                        .and_then(|c| c.context_window_input)
                        .filter(|w| *w > 0);
                    let resolution =
                        crate::window_contract::resolve_window(&resolved.bare_model, explicit);
                    compaction.set_window_resolution(&resolved.bare_model, resolution);
                    if resolution.source == crate::window_contract::WindowSource::Default {
                        tracing::warn!(
                            session_id = %handle.session_id,
                            model = %resolved.bare_model,
                            window = resolution.window,
                            "turn 覆盖模型窗口未经显式配置且静态能力表未命中，按默认值兜底"
                        );
                    }
                }
                model_override = Some(resolved.bare_model);
            }
            Ok(resolved) => {
                tracing::debug!(
                    session_id = %handle.session_id,
                    from = %baseline.provider_name,
                    to = %resolved.provider_name,
                    "turn 覆盖模型跨 provider，等下次 run 生效"
                );
            }
            Err(error) => {
                tracing::debug!(
                    session_id = %handle.session_id,
                    error = %error,
                    "turn 覆盖模型解析失败，保留装配期模型"
                );
            }
        }
    }
    // 工具面覆盖：allowlist/blocked/mcp_servers 与装配期偏离时过滤当前定义面
    // （output_tool 合成工具不参与——定义面覆写无执行实例支撑，不追加）。
    let face_changed = slot.tool_allowlist != baseline.allowlist
        || slot.blocked_tools != baseline.blocked
        || slot.mcp_servers != baseline.mcp_servers;
    let tool_definitions = face_changed.then(|| filter_definitions(&slot, prep.tool_definitions));
    // 参数面覆盖（槽驱动）：槽非 None 且与装配期偏离才产出（None = 保留装配
    // 值，槽回退即自然撤销）。
    let temperature = slot
        .temperature
        .filter(|t| Some(*t) != baseline.temperature);
    let reasoning_effort = slot
        .reasoning_effort
        .filter(|r| Some(*r) != baseline.reasoning_effort);
    let max_tokens = slot
        .max_output_tokens
        .filter(|n| Some(*n) != baseline.max_output_tokens);
    // agent_prompt 变更 → 按「分节 1 插值 + 缓存尾部」重组合 system_prompt
    // （分节 1 独立重算，环境/工具/文件引用等尾部与装配期同源直接复用）。
    // 插值失败 fail-open（保留装配期提示词，下一 run 装配 fail-fast 兜底）。
    let system_prompt = (slot.agent_prompt != baseline.agent_prompt)
        .then(|| {
            let (cached, anchor) = handle
                .prompt_anchor
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()?;
            let section1 = recompose_section1(
                &handle.workspace_path,
                slot.model.as_deref(),
                default_model,
                slot.agent_prompt.as_deref(),
            )
            .ok()?;
            Some(format!(
                "{section1}\n\n{}",
                cached.get(anchor + 2..).unwrap_or("")
            ))
        })
        .flatten();
    // output_tool / tool_search_mode 变更：定义面覆写无执行实例支撑，next run
    // 装配消费（槽值随下轮 input），此处留痕。
    if slot.output_tool != baseline.output_tool
        || slot.tool_search_mode != baseline.tool_search_mode
    {
        tracing::debug!(
            session_id = %handle.session_id,
            "输出工具/工具搜索模式变更下次 run 装配生效"
        );
    }
    if model_override.is_none()
        && tool_definitions.is_none()
        && system_prompt.is_none()
        && temperature.is_none()
        && reasoning_effort.is_none()
        && max_tokens.is_none()
    {
        return None;
    }
    Some(RequestOverride {
        model: model_override,
        system_prompt,
        tool_definitions,
        temperature,
        reasoning_effort,
        max_tokens,
    })
}

/// 按覆盖槽过滤工具定义面（镜像 `apply_tool_face` 三重过滤：allowlist 保留 →
/// blocked 剔除 → `mcp__<server>__` 前缀按 server 白名单收敛）。
fn filter_definitions(slot: &TurnOverrides, defs: Vec<ToolDefinition>) -> Vec<ToolDefinition> {
    defs.into_iter()
        .filter(|def| {
            let name = def.name.as_str();
            if let Some(list) = &slot.tool_allowlist {
                list.iter().any(|n| n == name)
            } else {
                !slot.blocked_tools.iter().any(|b| b == name)
                    && (!name.starts_with("mcp__")
                        || slot.mcp_servers.as_ref().is_none_or(|servers| {
                            servers
                                .iter()
                                .any(|s| name.starts_with(&format!("mcp__{s}__")))
                        }))
            }
        })
        .collect()
}

/// 会话 trace 锚点解析端口（session_id → 锚点；create / 恢复路径登记、
/// delete 移除，M10c-3 由 `attach_run_host` 注入实现）。
pub(crate) type TraceAnchorResolver = Arc<dyn Fn(&str) -> Option<SessionTraceAnchor> + Send + Sync>;

/// 会话 run 宿主：句柄注册表 + 忙碌表 + 未决审批表 + 事件广播。
pub struct SessionRunHost {
    handles: Mutex<HashMap<String, Arc<SessionRunHandle>>>,
    busy: Arc<Mutex<HashMap<String, BusyKind>>>,
    pending: Arc<PendingTable>,
    emitter: SessionBroadcast,
    /// 常驻 driver 注册表（路径 A）：每会话一个 `SessionResident`（跨 run 存活），
    /// `start_run` 空闲分支惰性构造并 spawn `spawn_drive`。会话删除时移除。
    residents: Mutex<HashMap<String, Arc<resident::SessionResident>>>,
    /// 会话 trace 锚点解析器（M10c-3）：run spawn 时把 run span 挂到会话
    /// trace；`None` = 独立 trace（测试缺省）。
    trace_anchor_resolver: Option<TraceAnchorResolver>,
    /// 记忆两阶段流水线（可选）：run 终态触发提取/整合 fork-agent；
    /// `None` = 未注入（测试缺省）。
    memory_pipeline: Option<Arc<crate::memory_pipeline::MemoryPipeline>>,
    /// 本轮改动摘要存储（deliverables 一期；`None` = 未装配，不记录改动）。
    changes: Option<Arc<changes::ChangesStore>>,
    /// 门面依赖快照（`SessionResident` 构造用；`None` = 未注入，常驻 driver
    /// 不启动——测试/未接线场景缺省）。
    facade_deps: Option<resident::FacadeDeps>,
    /// 宿主弱自引用（`ensure_resident` 构造 resident 的宿主弱引用用；`register`
    /// / `attach_run_host` 以 Arc 存在时登记）。
    self_weak: std::sync::OnceLock<std::sync::Weak<Self>>,
}

impl SessionRunHost {
    pub fn new(emitter: SessionBroadcast) -> Self {
        Self {
            handles: Mutex::new(HashMap::new()),
            busy: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(Mutex::new(HashMap::new())),
            emitter,
            residents: Mutex::new(HashMap::new()),
            trace_anchor_resolver: None,
            memory_pipeline: None,
            changes: None,
            facade_deps: None,
            self_weak: std::sync::OnceLock::new(),
        }
    }

    /// 注入门面依赖快照（路径 A 常驻 driver）：会话服务在 `attach_run_host`
    /// 时注入，供 `start_run` 空闲分支惰性构造 `SessionResident`。`None` 时
    /// 常驻 driver 不启动（测试/未接线场景回退 per-run spawn 路径）。
    pub(crate) fn with_facade_deps(mut self, deps: resident::FacadeDeps) -> Self {
        self.facade_deps = Some(deps);
        self
    }

    /// 注入外部忙碌表（M10c-3）：与 `SessionRuntime.busy_sessions` 共享同一实例，
    /// 使 submit / running / 压缩互斥等外围读点与 run 编排同源（测试缺省自建）。
    pub(crate) fn with_busy(mut self, busy: Arc<Mutex<HashMap<String, BusyKind>>>) -> Self {
        self.busy = busy;
        self
    }

    /// 注入会话 trace 锚点解析器（M10c-3）：run spawn 时把 run span 挂到会话
    /// trace，使 run 内 LLM / 工具 span 与会话同 trace（测试缺省 `None`）。
    pub(crate) fn with_trace_anchor_resolver(mut self, resolver: TraceAnchorResolver) -> Self {
        self.trace_anchor_resolver = Some(resolver);
        self
    }

    /// 注入记忆两阶段流水线：run 终态触发提取/整合 fork-agent（失败静默；
    /// 测试缺省 `None`）。
    pub(crate) fn with_memory_pipeline(
        mut self,
        pipeline: Arc<crate::memory_pipeline::MemoryPipeline>,
    ) -> Self {
        self.memory_pipeline = Some(pipeline);
        self
    }

    /// 注入本轮改动摘要存储（deliverables 一期；测试缺省 `None`）。
    pub(crate) fn with_changes(mut self, store: Arc<changes::ChangesStore>) -> Self {
        self.changes = Some(store);
        self
    }

    /// 注册会话句柄（同 id 覆盖——M10c 装配路径使用）：同时在句柄上注入强推
    /// 拉起端口（`force_pull_up`，捕获宿主弱引用），供 run 收尾拉起暂存输入；
    /// 类型擦除（[`ForcePullUp`]）避免句柄 ↔ 宿主 auto-trait 循环引用。
    pub(crate) fn register(host: &Arc<Self>, handle: Arc<SessionRunHandle>) {
        // 登记宿主弱自引用（`ensure_resident` 构造 resident 的宿主弱引用用）。
        let _ = host.self_weak.set(Arc::downgrade(host));
        let weak = Arc::downgrade(host);
        let sid = handle.session_id.clone();
        let _ = handle.force_pull_up.set(Arc::new(move |input: RunInput| {
            let weak = weak.clone();
            let sid = sid.clone();
            Box::pin(async move {
                let host = weak.upgrade().ok_or_else(|| "宿主已释放".to_string())?;
                host.start_run(&sid, input).await
            }) as BoxFuture<'static, Result<StartOutcome, String>>
        }));
        host.lock_handles()
            .insert(handle.session_id.clone(), handle);
    }

    /// 注销会话句柄（会话删除时调用；活跃 run 由 delete 流程先行取消）。
    pub(crate) fn remove(&self, session_id: &str) {
        self.lock_handles().remove(session_id);
        // 常驻 driver：取消并移除注册表项（driver 收口散场；活跃 run 取消令牌
        // 由调用方先行 `cancel_run` 置位）。
        if let Some(resident) = self
            .residents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session_id)
        {
            resident.cancel();
        }
    }

    /// 惰性构造并登记常驻 driver（路径 A）：`facade_deps` 注入时从会话句柄的
    /// steering 队列（会话级 inbox）构造每会话独立常驻 driver，spawn 外层
    /// 循环（挂起等投递 → 拉取输入 → `run_resident_once` 开 run）。幂等且
    /// 自愈：命中已登记 resident 时校验存活与队列实例一致性——driver 已散场
    /// （异常收口）或 inbox 与当前句柄 steering 队列分离（句柄重建竞态，诊断
    /// D1/D2）则弃旧重建。`facade_deps` 未注入（测试/未接线场景）返回 `None`，
    /// `start_run` 回退 per-run spawn 路径。
    fn ensure_resident(&self, session_id: &str) -> Option<Arc<resident::SessionResident>> {
        self.facade_deps.as_ref()?;
        let handle = self.handle(session_id)?;
        let queue = handle.steering.clone()?;
        let mut guards = self
            .residents
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guards.get(session_id).cloned() {
            let diverged = !Arc::ptr_eq(&existing.inbox, &queue);
            if !existing.is_dead() && !diverged {
                return Some(existing);
            }
            // 自愈重建：仅 `start_run` 空闲分支可达（活跃 run 走 busy 入队），
            // 旧 driver 处于挂起态、inbox 已排空，取消无条目损失；句柄重建侧
            // 经 `resident_inbox` 复用同实例，规避分离的产生。
            tracing::warn!(
                session = %session_id,
                diverged,
                "常驻 driver 散场/队列分离，重建 resident"
            );
            guards.remove(session_id);
            existing.cancel();
        }
        let self_weak = self
            .self_weak
            .get()
            .cloned()
            .unwrap_or_else(std::sync::Weak::new);
        let resident = Arc::new(resident::SessionResident::new(
            Arc::clone(&queue),
            session_id.to_string(),
            self_weak,
        ));
        // spawn 常驻 driver（JoinHandle 由 resident 自持，`is_dead` 探测；
        // 会话删除经 `resident.cancel()` 收口后 join 自然完成）。
        resident.spawn_drive();
        guards.insert(session_id.to_string(), Arc::clone(&resident));
        Some(resident)
    }

    /// 会话忙碌状态（`GET /running` 的 `session_phases` 来源）。
    pub(crate) fn handle(&self, session_id: &str) -> Option<Arc<SessionRunHandle>> {
        self.lock_handles().get(session_id).cloned()
    }

    /// 常驻 driver 当前 inbox 队列实例（诊断 D1）：句柄重建（`get_or_load_
    /// handle`）时复用，保证忙时入队、run 装配 hooks、收尾 pull-up 消费三者
    /// 同源。`None` = 该会话无常驻 driver。
    pub(crate) fn resident_inbox(
        &self,
        session_id: &str,
    ) -> Option<Arc<crate::steering::SteeringQueue>> {
        self.residents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session_id)
            .map(|r| Arc::clone(&r.inbox))
    }

    /// 未决审批/提问表（页面刷新恢复；M10c 接 `SessionRuntime.pending_approvals`）。
    pub fn pending_table(&self) -> Arc<PendingTable> {
        Arc::clone(&self.pending)
    }

    /// 会话忙碌状态（`GET /running` 的 `session_phases` 来源）。
    #[allow(dead_code)] // M10c sessions 主链路接线
    pub(crate) fn is_busy(&self, session_id: &str) -> Option<BusyKind> {
        self.lock_busy().get(session_id).copied()
    }

    /// 启动一次 run（设计 §4.1）：
    /// 1. 忙碌裁决：Compacting 拒绝；Turn 中且有 steering 队列 → 插话入队
    ///    （`InputQueued` 广播，返回 `Queued`）；无队列 → 拒绝；否则占位；
    /// 2. 装配（失败回滚占位）；
    /// 3. 生成 run_id / turn_uuid，构造 prompts（meta 注入段 + 主输入）；
    /// 4. 写桥登记首批 user 序列（meta 数 + 主输入）；
    /// 5. 复合 sink + 审批桥挂 `before_tool_call` 钩子；
    /// 6. spawn 主循环，终态收尾清理忙碌表与活跃令牌。
    pub async fn start_run(
        &self,
        session_id: &str,
        input: RunInput,
    ) -> Result<StartOutcome, String> {
        let handle = self
            .handle(session_id)
            .ok_or_else(|| format!("unknown session: {session_id}"))?;

        // 步骤 1：忙碌裁决。
        {
            let mut busy = self.lock_busy();
            match busy.get(session_id).copied() {
                Some(BusyKind::Compacting) => return Err("session is compacting".into()),
                // Turn = 回合进行中；ResidentIdle = 常驻空闲边界（轮已收口、run
                // 挂起等待投递）——两者投递路径一致：入 next-turn 排队，内核
                // `wait_idle` 唤醒后经 `claim_next_turn` 续轮（并恢复 Turn）。
                Some(BusyKind::Turn | BusyKind::ResidentIdle) => {
                    // 强推（设计 §三 Force）：「终止当前 turn」不存在一等概念——
                    // run 是取消最小单位。取消当前 run + 本输入暂存句柄槽，run
                    // 收尾（guard drop 清 busy 后）由宿主拉起新 run 消费；force
                    // 清零防拉起重放时二次取消。不依赖 steering 队列（交互工具
                    // 场景句柄可无队列），置于入队分支之前。
                    if input.force {
                        self.cancel_run(session_id);
                        let mut forced = input;
                        forced.force = false;
                        *handle
                            .pending_force
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Some(forced);
                        return Ok(StartOutcome::Forced);
                    }
                    let Some(queue) = &handle.steering else {
                        return Err("session is busy".into());
                    };
                    // 交互自动路由（G2，对齐 dsh inbox 分区语义）：运行中用户
                    // 提交一律走 next-turn 排队（轮边界每轮消费一条，D-019），
                    // 附件随完整消息入队（D4）；系统通知等轮内提醒走 next-step
                    // 插话通道（`SteeringQueue::notify_*` 直推，不经此入口），
                    // promote 保留为显式插话升级。条目落 journal 供重启恢复。
                    // 覆盖字段随条目暂存侧表（r3b turn 级化：与 `deliver` 同源，
                    // 轮边界 claim_next_turn 按 id 合并刷新覆盖槽——turn 级
                    // 输入的 temperature/agent_prompt 等在该轮生效）。
                    let overrides = TurnOverrides::from_input(&input);
                    let message = crate::steering::PendingMessage {
                        content: input.content,
                        meta: false,
                    };
                    let item_id = queue.push_follow_up_journaled(message.clone());
                    queue_journal::record_queued(
                        &handle.bridge(),
                        &item_id,
                        queue_journal::QueueChannel::FollowUp,
                        &message,
                    );
                    if let Some(resident) = self
                        .residents
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(session_id)
                        .cloned()
                    {
                        resident
                            .overrides
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(item_id.clone(), overrides);
                    }
                    let event = SessionEvent::InputQueued {
                        id: item_id.clone(),
                        text: message.text_of(),
                    };
                    (self.emitter)(session_id, &event);
                    return Ok(StartOutcome::Queued { item_id });
                }
                None => {
                    busy.insert(session_id.to_string(), BusyKind::Turn);
                }
            }
        }

        // 常驻 driver 路径（路径 A）：`facade_deps` 已注入时，空闲 run 收敛为
        // 「投递 inbox + 唤醒常驻 driver」。busy 已在裁决分支占位，driver 外层
        // 循环经 `run_resident_once` 消费输入开 run（busy 清理 + reactive 自愈
        // + 记忆触发均在其中）。未注入（测试/未接线场景）回退下方 per-run
        // spawn 路径。
        if let Some(resident) = self.ensure_resident(session_id) {
            let item_id = resident.deliver(input);
            // 投递即受理：inbox 非空唤醒 driver 自动续轮（`Started` 语义；条目
            // id 与 journal 配对同源）。
            tracing::debug!(session_id = %session_id, item_id = %item_id, "常驻 driver 投递输入");
            return Ok(StartOutcome::Started);
        }

        // 步骤 1.5–5：装配（提取为独立方法，供常驻 driver 的 `run_resident_once`
        // 复用——每次 run 边界重新装配同一形态；失败回滚忙碌占位见方法内）。
        let AssembledRun {
            prompts,
            mut context,
            config,
            cancel,
            resolved,
            sink,
        } = self
            .assemble_run(
                session_id, &handle, input, /*resident*/ None, /*sink*/ None,
            )
            .await?;

        // 步骤 6：spawn 主循环。取消经合成 Aborted 消息同样走 AgentEnd 收尾，
        // 忙碌表/活跃令牌在唯一出口清理。
        *handle.active.lock().unwrap_or_else(PoisonError::into_inner) = Some(cancel.clone());
        let busy = Arc::clone(&self.busy);
        let cleanup_handle = Arc::clone(&handle);
        let sid = session_id.to_string();
        let compaction = handle.compaction.clone();
        // 记忆流水线触发依赖（run 终态消费；None = 未注入）。
        let memory_pipeline = self.memory_pipeline.clone();
        let workspace = cleanup_handle.workspace_path.clone();
        let partition = Arc::clone(&cleanup_handle.deps.partition);
        // run span 挂到会话 trace 锚点（任务未 poll 时 set_parent 生效；
        // Instrument 包裹 async block——guard 直接 enter 会跨 await 泄漏上下文）。
        let run_span = tracing::info_span!("session.run", session_id = %session_id);
        if let Some(resolver) = &self.trace_anchor_resolver {
            if let Some(anchor) = resolver(session_id) {
                anchor.set_parent_of(&run_span);
            }
        }
        // 主循环经 harness 门面装配（`session_run::driver`）：宿主注入端口与
        // 已解析产物，装配归属见 `docs/decisions/adr-002-main-session-adopts-agent-runtime.md`。
        tokio::spawn(async move {
            // panic 兜底：guard 在 Drop 中补做忙碌表/活跃令牌清理（unwind 亦覆盖）。
            let cleanup = RunCleanupGuard {
                busy: Arc::clone(&busy),
                handle: Arc::clone(&cleanup_handle),
                sid: sid.clone(),
            };
            let run = AssertUnwindSafe(driver::run_session_loop(driver::LoopRun {
                handle: &cleanup_handle,
                prompts,
                context: &mut context,
                config: &config,
                cancel: &cancel,
                resolved: &resolved,
                sink: Arc::clone(&sink),
            }))
            .catch_unwind()
            .await;
            match run {
                Err(payload) => {
                    // run 内 panic → 合成错误进流终态，前端据此解锁运行态；否则
                    // 忙碌表虽被 guard 清理，UI 仍悬挂"思考中"。
                    let detail = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "unknown panic payload".into());
                    tracing::error!(session_id = %sid, detail, "run panicked; emitting model_error terminal");
                    emit_model_error_terminal(
                        &sink,
                        &config.model,
                        format!("run aborted by internal panic: {detail}"),
                    );
                }
                Ok(Err(e)) => {
                    // loop 前置失败（InvalidContinue，run 路径防御性不可达）：
                    // 同 panic 路径合成错误终态，避免 UI 悬挂。
                    tracing::error!(session_id = %sid, error = %e, "run failed before loop; emitting model_error terminal");
                    emit_model_error_terminal(
                        &sink,
                        &config.model,
                        format!("run aborted by loop error: {e}"),
                    );
                }
                Ok(Ok(output)) => {
                    // 收口原因显式化（TurnReason）：编排侧观测点（reactive 自愈
                    // 门控、后续 Force 拉起策略均据此判定）。
                    tracing::debug!(session_id = %sid, reason = ?output.reason, "run finished");
                    if output.reason == TurnReason::Error {
                        // reactive 静默自愈（设计 §4.7 第 3 条，M4）：sink 已写窗
                        // 口覆盖 + 溢出闩并吞掉首段终态（pending 待办），此处 take
                        // 后手动压缩（边界模型，持久上下文不动）→ 弹出错误
                        // assistant 消息续跑（`run_agent_loop_continue` 要求末条
                        // 非 assistant）。续跑走同一 sink（turn_started 已置位，
                        // 不重发 turn_start）；成功则单终态 completed（轮级合并）。
                        if let Some(compaction) = &compaction {
                            if let Some(message) = sink.take_pending_self_heal() {
                                if let Some(limit) = parse_input_limit_from_error(
                                    &message,
                                    compaction.output_reserve(),
                                ) {
                                    compaction.set_window_override(limit);
                                    // 自愈审计落盘（M2）：恢复期反扫回放，重启后
                                    // 分母仍为真值。
                                    sink.ctx.bridge.append_audit(
                                        "window_override",
                                        &serde_json::to_string(&WindowOverrideRecord {
                                            model: crate::utils::bare_model(&config.model)
                                                .to_string(),
                                            window: limit,
                                        })
                                        .unwrap_or_default(),
                                    );
                                    if matches!(
                                        context.messages.last(),
                                        Some(AgentMessage::Assistant(_))
                                    ) {
                                        context.messages.pop();
                                    }
                                    let _ = compaction.compact_now(&context.messages).await;
                                    let _ = driver::run_continue_loop(driver::ContinueRun {
                                        handle: &cleanup_handle,
                                        context: &mut context,
                                        config: &config,
                                        cancel: &cancel,
                                        resolved: &resolved,
                                        sink: Arc::clone(&sink),
                                    })
                                    .await;
                                    // 残留兜底（最多一次自愈）：续跑仍 prompt_too_long
                                    // → sink 再次挂起并吞终态 → 合成显式错误终态。
                                    // 文本不含 prompt_too_long 关键词，避免 sink 错误
                                    // 路径再次拦截进静默分支（终态丢失）。
                                    if sink.take_pending_self_heal().is_some() {
                                        emit_model_error_terminal(
                                            &sink,
                                            &config.model,
                                            "上下文窗口自愈未收敛，仍超出模型上下文限制"
                                                .to_string(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // run 终态：触发记忆提取/整合流水线（fire-and-forget，失败静默）。
            if let Some(pipeline) = &memory_pipeline {
                pipeline.on_run_finished(&partition, workspace, sid.clone());
            }
            // 清理先行释放（busy 清空 + 活跃令牌清位）先于强推拉起：拉起复用
            // start_run 忙碌裁决，须观察到空闲态。panic 路径 guard 仍随栈展开兜底。
            drop(cleanup);
            // Force 拉起（设计 §三）：强推输入在 busy 清理后经拉起端口重开
            // run 消费。force 已在受理时清零（重放不二次取消）；竞态被抢先
            // 占位时收敛为排队入队，由占位 run 的轮边界消费，无循环。
            // 端口未注入（测试直构句柄未 register）时丢弃并留痕。
            let forced = cleanup_handle
                .pending_force
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let force_pulled = forced.is_some();
            if let Some(forced_input) = forced {
                match cleanup_handle.force_pull_up.get() {
                    Some(pull_up) => {
                        if let Err(error) = pull_up(forced_input).await {
                            tracing::warn!(session_id = %sid, error = %error, "强推输入拉起新 run 失败");
                        }
                    }
                    None => {
                        tracing::warn!(session_id = %sid, "强推拉起端口未注入，强推输入未拉起");
                    }
                }
            }
            // 队列 pull-up（G3 滞留竞态闭合，dsh wakeRequested 语义）：最后一次
            // 轮边界检查后入队的消息会滞留至下次 run——run 收尾（busy 清理后）
            // 队列非空则经同款端口拉起新 run 消费。用户主动取消不拉起（keepInbox，
            // 留给用户下一步动作消费）；强推已拉起新 run 时不重复拉起（新 run 的
            // step / 轮边界 claim 会消费残留条目）。错误终态（Error 收尾）任务
            // 仍正常落至此处，滞留消息不因模型错误而丢失。
            if !force_pulled && !cancel.is_cancelled() {
                if let Some(queue) = &cleanup_handle.steering {
                    if let Some((input, claim)) = take_pull_up_input(queue) {
                        for id in &claim.journal_ids {
                            queue_journal::record_injected(&cleanup_handle.bridge(), id);
                        }
                        match cleanup_handle.force_pull_up.get() {
                            Some(pull_up) => {
                                if let Err(error) = pull_up(input).await {
                                    tracing::warn!(session_id = %sid, error = %error, "滞留排队消息拉起新 run 失败");
                                }
                            }
                            None => {
                                tracing::warn!(session_id = %sid, "强推拉起端口未注入，滞留排队消息未拉起");
                            }
                        }
                    } else {
                        // 队列空：goal 续跑判定（idle 收尾；竞争让行已由队列
                        // 非空分支保证——人类输入优先，goal 让行到下次 idle）。
                        pull_goal_round(&cleanup_handle, &sid).await;
                    }
                }
            }
        }
        .instrument(run_span));
        Ok(StartOutcome::Started)
    }

    /// run 输入预备（步骤 1.5–1.7，常驻与 per-run 装配共用）：会话事件发射
    /// 器 + 钩子接线实例、pending_meta / session_start 注入段并入、
    /// UserPromptSubmit veto 单帧收尾（busy 清位在方法内）与 skill search
    /// 主动发现。`Err` = veto 拒绝 run（输入丢弃、busy 已清位、`run_end{model_error}`
    /// 终态单帧已发，调用方直接传播）。
    async fn prepare_run_input(
        &self,
        session_id: &str,
        handle: &Arc<SessionRunHandle>,
        input: &mut RunInput,
        sink: Option<&Arc<RunSink>>,
    ) -> Result<(SessionEventEmitter, Arc<HookWiring>), String> {
        // 步骤 1.5：会话事件发射器（钩子与复合 sink 共用）+ 钩子接线实例。
        let emit: SessionEventEmitter = {
            let sid = session_id.to_string();
            let emitter = Arc::clone(&self.emitter);
            Arc::new(move |event: &SessionEvent| (emitter)(&sid, event))
        };
        // 路径 A 常驻 driver：复用会话级 `HookWiring`（跨 run 存活），每次 run
        // 装配前 `reset_run` 重置 per-run 易失状态（pending/injected/terminated）；
        // per-run spawn 路径（测试/未接线）仍新建实例。
        let wiring = if self.facade_deps.is_some() {
            let wiring = handle.session_wiring(Arc::clone(&emit));
            wiring.reset_run();
            wiring
        } else {
            HookWiring::new(
                handle.hooks.clone(),
                Arc::clone(&handle.transcript),
                Arc::clone(&emit),
            )
        };

        // 步骤 1.6：UserPromptSubmit 钩子（仅用户输入；在输入段落盘前
        // 执行）。blocking → 回滚占位 + `user_prompt_hook_blocked`
        // 错误事件，拒绝 run（主输入不落盘）；contexts 并入 meta 注入段与主输入
        // 同批落盘。
        // session_start meta 注入段（`run_session_start` 产出槽）先并入：注入序
        // 按 meta 队列插入序（session_start 创建期入队 → user_prompt_submit
        // 轮期入队，drain 按插入序落盘）。
        input.meta_contexts.extend(std::mem::take(
            &mut *handle
                .pending_meta
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        ));
        if input.source == RunSource::User {
            let input_text = blocks_text(&input.content);
            match wiring.user_prompt_submit(&input_text).await {
                Ok(contexts) if !contexts.is_empty() => {
                    input.meta_contexts.extend(contexts);
                }
                Ok(_) => {}
                Err(message) => {
                    self.lock_busy().remove(session_id);
                    let text = format!(
                        "User prompt submission blocked: {message}\nOriginal prompt: {input_text}"
                    );
                    // run 未启动即失败：以 `run_end{model_error}` 单帧收尾（run_id
                    // 尚未生成、result item 不落盘，errors 携带阻断详情），对齐
                    // 错误终态单帧语义。常驻复用路径下同步登记 AgentEnd 投影
                    // 抑制与 run 开启位闭合（内核随后 AgentEnd 不重复投影，
                    // 下一 `begin_run` 不误判链式闭合）。
                    (emit)(&SessionEvent::RunEnd {
                        run_id: String::new(),
                        outcome: "model_error".to_string(),
                        reason: None,
                        iterations: 0,
                        usage: Default::default(),
                        context: None,
                        errors: Some(vec![text.clone()]),
                        uuid: String::new(),
                    });
                    if let Some(sink) = sink {
                        sink.ctx
                            .suppress_agent_end
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        sink.close_run();
                    }
                    return Err(text);
                }
            }

            // 步骤 1.7：skill search 主动发现（P2 / D-C、D-I）：User 输入同步检索 +
            // 会话去重 + 自动加载组装发现文本，并入 meta 注入段；开关关闭或无新
            // 结果时为 None，零开销跳过。
            if let Some(text) = handle
                .skill_search
                .as_ref()
                .and_then(|d| d.discovery_text(&input_text))
            {
                input.meta_contexts.push(text);
            }
        }
        Ok((emit, wiring))
    }

    /// run 标识与开轮 prompts 构造（步骤 3–4，常驻外层循环与 per-run 装配
    /// 共用）：meta 注入段逐条以 `<system-reminder>` 包裹 + 主输入 user 消息、
    /// 审批审计 sink、改动记录器异步启动，产出 per-run
    /// 作用域（[`RunScope`]）与首批 meta 计数（供 [`Self::assemble_run`] 在
    /// RunSink 持有的桥实例上登记首批 user 序列）。`input` 被消费（content move 进主输入消息）。
    async fn build_run_scope(
        &self,
        session_id: &str,
        handle: &Arc<SessionRunHandle>,
        input: RunInput,
        model: &str,
        cancel: &CancellationToken,
    ) -> (
        Vec<AgentMessage>,
        RunScope,
        crate::bridges::approval::ApprovalAuditSink,
        usize,
    ) {
        let run_id = next_uuid();
        let turn_uuid = next_uuid();
        let meta_count = input.meta_contexts.len();
        let is_meta = input.source == RunSource::Meta;
        // 主输入是否落成一条可见的 user 消息：meta（内部触发）与 retry（复用
        // 历史里已有的提问）都不注入，避免重复提问气泡与重复上下文。
        let appends_user = !matches!(input.source, RunSource::Meta | RunSource::Retry);
        let input_text = blocks_text(&input.content);
        let mut prompts: Vec<AgentMessage> = input
            .meta_contexts
            .iter()
            .map(|text| AgentMessage::user_meta_text(wrap_system_reminder(text)))
            .collect();
        if appends_user {
            prompts.push(AgentMessage::User(UserMessage {
                content: input.content,
                meta: false,
                // 排队溯源 id：常驻 driver 从 follow-up 分区拉取时透传条目 id，
                // sink 据此做 `input_injected` journal 配对（`None` = 常规定向）。
                queue_id: input.queue_id.clone(),
            }));
        }

        // 审批审计 sink（对齐 dsh approval/*：asked/decided 成对落 notice item，
        // log-only——历史重建跳过 Notice，不进模型上下文）。审计不消费首批
        // 序列计数，临时桥实例即可；首批序列登记在 assemble_run 里落到 RunSink
        // 持有的桥实例上（见该处注释）。
        let approval_audit: crate::bridges::approval::ApprovalAuditSink = {
            let bridge = handle.bridge();
            Arc::new(move |kind: &str, payload: &serde_json::Value| {
                bridge.append_audit(kind, &payload.to_string());
            })
        };
        let initial_user_count = if appends_user {
            meta_count + 1
        } else {
            meta_count
        };

        // 本轮改动记录器（deliverables 一期）：非 meta run 且配置了工作目录时
        // 装配；`start` 异步拍基线快照，turn 收口 / run 终态由 sink 收尾对比 +
        // 发事件。sidecar 路径随会话工作目录解析（Phase 4 持久化）。
        let changes = if !is_meta && !handle.workspace_path.as_os_str().is_empty() {
            self.changes.as_ref().map(|store| {
                let sidecar = changes::persist::sidecar_path(&handle.workspace_path, session_id);
                changes::TurnChangesRecorder::new(
                    Arc::clone(store),
                    session_id.to_string(),
                    turn_uuid.clone(),
                    handle.workspace_path.clone(),
                    Some(sidecar),
                )
            })
        } else {
            None
        };
        if let Some(recorder) = &changes {
            recorder.start().await;
        }
        // 分母 = 真实窗口口径（与压缩策略 / context-usage API 同源；
        // `config.max_tokens` 是输出预留（harness LoopConfig 语义，默认 4096），
        // 不能当窗口用）。
        let max_window = handle.compaction.as_ref().map_or_else(
            || ava_harness::compaction::context_display_window(None, model),
            |c| c.input_window(model),
        );
        let scope = RunScope {
            run_id,
            input_text: if appends_user {
                input_text
            } else {
                String::new()
            },
            source: input.source,
            turn_uuid,
            initial_user_count,
            cancel: cancel.clone(),
            max_window,
            changes,
            goal_round: input
                .goal_round
                .as_ref()
                .map(|gr| (gr.goal_id.clone(), gr.round)),
        };
        (prompts, scope, approval_audit, meta_count)
    }

    /// 装配一次 run（路径 A：`start_run`、常驻外层循环与内核 turn 边界 claim
    /// 共用同一装配入口）。步骤 1.5–5：事件发射器/钩子接线 → UserPromptSubmit →
    /// 装配 → 窗口契约 → 交互替换 → 工具面收敛 → 开销刷新 → run 标识/prompts →
    /// 桥登记 → 复合 sink + 钩子链组装。失败回滚忙碌占位（`user_prompt_hook_blocked`
    /// 阻断在方法内以 `run_end{model_error}` 单帧收尾并返回 `Err`）。
    ///
    /// `sink`：常驻单层循环下复用同一 [`RunSink`] 实例跨 run 轮换（`None` =
    /// 首 run 新建；`Some` = 经 [`RunSink::begin_run`] 轮换 per-run 作用域，
    /// 内核 emit 绑定不换实例）。
    async fn assemble_run(
        &self,
        session_id: &str,
        handle: &Arc<SessionRunHandle>,
        mut input: RunInput,
        resident: Option<Arc<resident::SessionResident>>,
        sink: Option<Arc<RunSink>>,
    ) -> Result<AssembledRun, String> {
        // turn 覆盖槽写入（第二步装配三拆）：本次 run 的覆盖字段成为 per-step
        // refresh（prepare_request）的基线槽值；turn 边界（resident 路径）
        // peek 消费新条目覆盖时刷新。槽值同时留作基线快照源（`input` 在装配
        // 中途被部分 move，基线不可再借）。
        let mut initial_overrides = TurnOverrides::from_input(&input);
        *handle
            .turn_overrides
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(initial_overrides.clone());
        // 步骤 1.5–1.7：run 输入预备（发射器/接线/注入段合并/veto 单帧/skill
        // search）。veto 拒绝时 busy 已清位 + 终态单帧已发，直接传播 `Err`。
        let (emit, wiring) = self
            .prepare_run_input(session_id, handle, &mut input, sink.as_ref())
            .await?;

        // 步骤 2：装配（失败回滚忙碌占位）。
        let mut output = match handle.assemble(&mut input).await {
            Ok(output) => output,
            Err(err) => {
                self.lock_busy().remove(session_id);
                return Err(err);
            }
        };
        // 生效 agent_prompt 回写覆盖槽与基线（handle 会话默认已合并进 input）：
        // per-step refresh 以生效值为比对锚——显式覆盖（follow-up 带 agent_prompt）
        // 才触发重组合，会话默认绑定不误触发。
        initial_overrides.agent_prompt = input.agent_prompt.clone();
        *handle
            .turn_overrides
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(initial_overrides.clone());
        // prompt 缓存 + 分节 1 锚点（turn 级 agent_prompt 重组合的尾部来源）。
        *handle
            .prompt_anchor
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = output
            .context
            .system_prompt
            .clone()
            .map(|sp| (sp, output.agent_section1_len));
        // 步骤 2.1（B 窗口契约，S2「窗口有主」）：每 run 解析生效模型窗口
        // （显式配置 > 静态表 > 默认）种子写入压缩策略——模型切换分母即时跟随；
        // Default 来源 tracing warn 留痕（fail-loud；不下发前端）。
        if let Some(compaction) = &handle.compaction {
            let explicit = output
                .resolved
                .capabilities
                .as_ref()
                .and_then(|c| c.context_window_input)
                .filter(|w| *w > 0);
            let resolution = crate::window_contract::resolve_window(&output.config.model, explicit);
            compaction.set_window_resolution(&output.config.model, resolution);
            if resolution.source == crate::window_contract::WindowSource::Default {
                tracing::warn!(
                    session = %session_id,
                    model = %output.config.model,
                    window = resolution.window,
                    "模型窗口未经显式配置且静态能力表未命中，按默认值兜底"
                );
            }
        }
        // 提醒总线（M-reminder 提交 3）与快照 slot 投影（H2）：随会话句柄装配，
        // 由宿主组合进 `prepare_step`（每步 preStep 统一供给，digest 去重 + 预算；
        // 内核零 poll、不感知总线存在）——组合见下方 `config` 装配点。

        // 步骤 2.5：交互工具替换（M10c-2）：builtin 占位载体 → 会话交互端口
        // 实现；元数据同步置免审批（主机制 = before_tool_call 名单短路——交互
        // 分支完全绕过 PreToolUse 钩子与审批，控制类工具行为）。
        let mut metadata = output.metadata;
        {
            let notify: InteractiveNotify = {
                let pending = Arc::clone(&self.pending);
                let emit = Arc::clone(&emit);
                let sid = session_id.to_string();
                Arc::new(move |event: &SessionEvent| {
                    track_pending(&pending, &sid, event);
                    (emit)(event);
                })
            };
            replace_in_context(
                &mut output.context,
                handle.interactive.as_ref(),
                Some(notify),
                &mut metadata,
            );
        }

        // 步骤 2.4：运行时工具面收敛与采样覆盖（M10d-2，编排节点回合）：
        // 黑名单/MCP/白名单过滤 + 合成输出工具追加（metadata 同步对齐）；
        // 默认面（全零值）零开销跳过。温度/最大输出覆盖 LoopConfig（在 2.6
        // 开销估算之前生效，压缩基线反映收敛后的工具面）。
        apply_tool_face(&mut output.context.tools, &mut metadata, &input);
        if let Some(t) = input.temperature {
            output.config.temperature = Some(t);
        }
        if let Some(n) = input.max_output_tokens {
            output.config.max_tokens = n;
        }

        // 步骤 2.6：固定开销刷新（M10c-3 装配接线）：句柄构造时工具面未装配
        // （overhead 零值基线），此处装配产物已定，以 system_prompt 与工具
        // schema 字节估算刷新压缩阈值基线（estimate_overhead = 字节/4）。
        // 请求上下文种子（H5 压缩挂载点迁移）：transform_context 已前移至
        // runner preStep 边界、先于每请求的 prepare_request 执行——首请求的
        // 影子请求前缀（system/tools）不能再依赖 prepare_request 刷新，装配期
        // 以本 run 的上下文种子（subagent/host.rs 同款先例）；此后每步由
        // prepare_request 刷新，一步陈旧 = dsh「上一路由请求的 tools」同款语义。
        if let Some(compaction) = &handle.compaction {
            let system_prompt = output.context.system_prompt.as_deref().unwrap_or("");
            let tools_bytes: usize = output
                .context
                .tools
                .iter()
                .map(|t| serde_json::to_string(&t.definition()).map_or(0, |s| s.len()))
                .sum();
            compaction.set_overhead_tokens(estimate_overhead(system_prompt, tools_bytes));
            compaction.set_request_context(
                output.context.system_prompt.clone(),
                output.context.tool_definitions(),
            );
        }

        // 步骤 3-5：run 标识/prompts/作用域 + 复合事件汇。首 run 新建（per-run
        // spawn 路径），常驻复用轮换：`begin_run` 先闭合上一 run 投影再轮换
        // RunScope（模型切换 run 时 max_window 随作用域刷新）。veto/装配失败
        // 已在上方收口传播。
        let cancel = CancellationToken::new();
        // 审批/提问/计划等待桥的 run-cancel 竞速槽同步轮换（与 active 令牌同源）：
        // interrupt 只置位 active 槽，引擎取消检查点在当前 await 返回后才生效；
        // 审批等待（bridge select）竞速的是本槽——不轮换则中断永不打断审批等待
        // （审批等待无时间超时，run 永卡 → busy 残留 → 后续提交全部静默排队）。
        *handle
            .run_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = cancel.clone();
        let (prompts, scope, approval_audit, meta_count) = self
            .build_run_scope(session_id, handle, input, &output.config.model, &cancel)
            .await;
        // R2 同源化（血缘 uuid 三点一线：turn_start 事件 / 落盘主输入 user item /
        // workspace_changes 事件与 sidecar turn_uuid）：首批 user 序列登记必须落
        // 在 loop 实际落盘的桥实例上（RunSink 持有者）。此前登记在 build_run_scope
        // 里临时 `handle.bridge()` 实例上——`bridge()` 每次调用都 new 一个计数归零
        // 的新实例，登记空转，主输入 uuid 永远走 `next_uuid()` 兜底，与 turn_uuid
        // 分叉：live 靠 turn_start 事件 uuid（scope.turn_uuid）侥幸对齐，重启回放
        // 的 turn.id（transcript user item uuid）查表 miss，workspace_changes 卡片
        // 不渲染。scope 在下方被 move，先取血缘值。
        let turn_uuid = scope.turn_uuid.clone();
        let goal_round = scope.goal_round.clone();
        // turn 级输入来源探针（方案 §4.4）：run 起始按输入来源刷新（每 run
        // 重置）；User→DirectHuman / Goal→GoalRound / 其余→NonHuman。Phase 4
        // goal_tool 权限矩阵（requireDirectHuman）消费读端。
        handle.turn_source.store(
            match &scope.source {
                RunSource::User => TurnSource::DirectHuman as u8,
                RunSource::Goal => TurnSource::GoalRound as u8,
                _ => TurnSource::NonHuman as u8,
            },
            std::sync::atomic::Ordering::Relaxed,
        );
        let sink = match sink {
            Some(sink) => {
                sink.begin_run(scope);
                sink
            }
            None => RunSink::new(RunSinkCtx {
                session_id: session_id.to_string(),
                scope: Mutex::new(scope),
                bridge: handle.bridge(),
                emit: Arc::clone(&emit),
                pending: Some(Arc::clone(&self.pending)),
                subagent: handle.subagent.as_ref().map(|w| w.emitter.clone()),
                skill: handle.skill.clone(),
                compaction: handle.compaction.clone(),
                goal: handle.goal.clone(),
                suppress_agent_end: std::sync::atomic::AtomicBool::new(false),
            }),
        };
        // meta / retry run 主输入不注入，序列残余 1 供 steering 插话按普通
        // user item 落盘（uuid 消费 turn_uuid，与 `InputInjected` 事件同源）。
        sink.ctx.bridge.begin_user_sequence(meta_count, turn_uuid);
        // goal 续跑轮落盘槽登记（预留/准入栅栏）：goal run 装配成功即置位，
        // 主输入 user item 落盘时消费（落盘带 `TranscriptSource::Goal`，rounds
        // 由 fold 派生精确 +1）；run 未开跑/装配失败则槽未置，预留作废不跳号。
        if let Some((goal_id, round)) = goal_round {
            sink.ctx.bridge.begin_goal_round(goal_id, round);
        }
        let mut config = output.config;
        // 切换必续跑兜底：NewContext 边界提交后若 goal 已终态且无排队输入，
        // run 会在轮输入为空时收口——新窗（交接笔记）从未被唤醒，任务静默
        // 停摆。提交点置位、prepare_turn 消费注入最小唤醒输入，保证「下一次
        // 模型请求落新窗」语义闭环。
        let switch_resume = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let switch_resume_turn = Arc::clone(&switch_resume);
        // 轮输入组合（编排控制：返回空即 run 收口）。goal 续跑不再走 run 内
        // poll 注入——每轮续跑是 idle 收尾后拉起的独立请求序列（run 收尾
        // pull-up 处判定拉起，对齐 dsh `startsRequestSeries`）；用户侧排队
        // 消息（follow-up）已迁移至 inbox `claim_next_turn`（内核 turn 边界
        // 优先消费，D-019 一条一轮），不再经此钩子。
        {
            config.hooks.prepare_turn = Some(Arc::new(move || {
                let switch_resume = Arc::clone(&switch_resume_turn);
                Box::pin(async move {
                    if switch_resume.swap(false, std::sync::atomic::Ordering::Relaxed) {
                        return vec![AgentMessage::User(UserMessage {
                            content: vec![InputContentBlock::Text {
                                text: "上下文窗口已切换完成。请依据交接笔记（视图起点）的 Next 段继续执行任务，无需等待用户输入。".into(),
                            }],
                            meta: false,
                            queue_id: None,
                        })];
                    }
                    Vec::new()
                }) as BoxFuture<'static, Vec<AgentMessage>>
            }) as ava_harness::PrepareTurn);
        }
        // 路径 A 常驻 driver：复用会话级审批桥（跨 run 存活，metadata/run-cancel
        // 为共享槽）；per-run spawn 路径仍构造 per-run 桥（快照语义）。
        let emit_for_approval = handle.approval_emitter(&self.pending, &self.emitter);
        // 沙箱升级审批下发通道槽填充（③ 沙箱拒绝升级通道）：`assemble` 期升级器
        // 已构造但 emit 不可得，此处补填；此后每次 run 复用同一槽（OnceLock 单填）。
        let _ = handle.escalation_emit.set(emit_for_approval.clone());
        // AI 审核结果下发（Auto 档 Critical 裁决 → 会话广播，仅展示不阻塞）。
        let review_emit = handle.approval_review_emitter(&self.emitter);
        let approval = if self.facade_deps.is_some() {
            handle.session_approval(emit_for_approval, Some(approval_audit), review_emit)
        } else {
            handle.approval_bridge(
                metadata,
                cancel.clone(),
                emit_for_approval,
                Some(approval_audit),
                review_emit,
            )
        };
        // 阶段3（设计 §7）：组合闭包拆独立 listener impl，注册序 listeners[0]
        // 最外层：[ReminderBus] → [SlotProjector] → [CompactionRequest] →
        // [Approval] → [HookRunner]。无法无损映射的闭包保留 hooks 双轨（见
        // listeners 模块文档）：transform_context（请求视图语义）/ prepare_turn
        // （轮输入供给）/ prepare_next_turn（整窗切换——turn_stopping 无输入/
        // 决策面，待 listener 能力扩展后迁移）。
        config.listeners = vec![
            Arc::new(listeners::ReminderBusListener::new(Arc::clone(
                &handle.reminder_bus,
            ))),
            Arc::new(listeners::SlotProjectorListener::new(
                handle.runtime_context.clone(),
            )),
        ];
        if let Some(compaction) = &handle.compaction {
            config
                .listeners
                .push(Arc::new(listeners::CompactionRequestListener::new(
                    Arc::clone(compaction),
                    Arc::clone(&handle.transcript),
                    output.resolved.provider_name.clone(),
                )));
        }
        config
            .listeners
            .push(Arc::new(listeners::ApprovalListener::new(
                Arc::clone(&wiring),
                Arc::clone(&approval),
            )));
        config
            .listeners
            .push(Arc::new(listeners::HookRunnerListener::new(Arc::clone(
                &wiring,
            ))));
        // transform_context：仅钩子 contexts 注入（drain pending 落盘 + injected
        // 重放）。压缩变换不在此手挂：由门面 `with_compaction` 组合到本钩子内层，
        // 恰好挂一次（ADR-003）。
        config.hooks.transform_context = Some(wiring.compose_transform());
        // 实际请求输出预留（dsh 对齐 compaction-basic「token 预算一律排除实际
        // 请求的输出预留」）：config.max_tokens 定型后写入压缩策略，阈值 /
        // 保留窗分母据此扣减——请求侧全额透传 max_output_tokens（如 131072）
        // 时，账本若仍按摘要钳制值（20K）预留会低估近半窗口，压缩永不触发
        // 直至撞 256001/256000 这类 1-token 越界。0 = 请求省略字段，不种。
        if config.max_tokens > 0 {
            if let Some(compaction) = &handle.compaction {
                compaction.set_output_reserve(config.max_tokens);
            }
        }
        // 装配期请求基线（第二步装配三拆）：记录装配已消费的 model / 工具面
        // 覆盖与命中 provider，供 per-step `prepare_request` 比对 turn 覆盖槽。
        let baseline = Arc::new(RequestBaseline::from_slot(
            &initial_overrides,
            &output.resolved.provider_name,
        ));
        // per-step 请求刷新（第二步装配三拆）：每请求比对 turn 覆盖槽与装配期
        // 基线，偏离时产出 RequestOverride——model 覆写仅同 provider 生效（流
        // 实例绑定装配期 provider，跨 provider 换模型会发错 client，等下次
        // run）；工具定义面按槽过滤（镜像 `apply_tool_face` 三重过滤）。覆盖
        // 一致 → `None` 零开销跳过；system_prompt 不做 refresh（提示词链组合
        // 成本高，`set_agent` 维持下一 run 生效语义）。
        {
            let handle = Arc::clone(handle);
            let router = Arc::clone(&handle.deps.router);
            let default_model = handle.deps.default_model.clone();
            config.hooks.prepare_request = Some(Arc::new(move |prep: RequestPreparation| {
                let handle = Arc::clone(&handle);
                let router = Arc::clone(&router);
                let baseline = Arc::clone(&baseline);
                let default_model = default_model.clone();
                Box::pin(async move {
                    refresh_request(&handle, &baseline, prep, &router, &default_model)
                }) as BoxFuture<'static, Option<RequestOverride>>
            }) as PrepareRequest);
        }
        // prepare_next_turn 整窗切换提交点（设计 §5.3）：NewContext 工具在
        // 交互分支登记 pending_handoff，批后在此消费——此刻 assistant + 全部
        // tool_results 已入列（boundary = 全史长度精确），且在外层 follow-up
        // poll 之前（提交后 run 不终止，下一次模型请求经压缩策略 transform
        // 落新窗，任务无缝续跑）。钩子不替换 context/model——切换视图由策略
        // transform 提供；payload 经 append_context_switch_notice 落盘（隐藏
        // 审计记录：重启边界恢复事实源，前端不渲染）。
        // 顺序论证（3a 单层收敛）：本钩子（handoff 提交）先于内核 turn 边界
        // `claim_next_turn` 完整装配执行——handoff 提交先落定，随后 claim
        // 才消费下一条输入开新 run。
        let handoff_hook: Option<PrepareNextTurn> = if let Some(interactive) = &handle.interactive {
            let pending_handoff = Arc::clone(&interactive.pending_handoff);
            let transcript = Arc::clone(&handle.transcript);
            let compaction = handle.compaction.clone();
            let switch_resume = Arc::clone(&switch_resume);
            Some(Arc::new(move |snapshot: TurnSnapshot| {
                let pending_handoff = Arc::clone(&pending_handoff);
                let transcript = Arc::clone(&transcript);
                let compaction = compaction.clone();
                let switch_resume = Arc::clone(&switch_resume);
                Box::pin(async move {
                    // 无压缩策略则不消费 pending（保留受理，待有策略的 run 提交）。
                    let Some(compaction) = &compaction else {
                        tracing::warn!("pending_handoff 存在但压缩策略未装配，整窗切换未提交");
                        return None;
                    };
                    // take-once：无 pending 零开销跳过（每轮钩子都会进来）。
                    let handoff = pending_handoff
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take()?;
                    // 提交（状态 + Finished(source="new_context")）；payload 随后落盘。
                    // 占用快照同步由 Finished.context 携带（measure 单一出口）。
                    let payload =
                        compaction.commit_context_switch(&snapshot.context.messages, &handoff);
                    let _ = append_context_switch_notice(&transcript, &payload);
                    // 切换已提交：置位唤醒标志，prepare_turn 空输入时注入最小
                    // 唤醒消息（切换必续跑兜底）。
                    switch_resume.store(true, std::sync::atomic::Ordering::Relaxed);
                    None
                }) as BoxFuture<'static, Option<NextTurn>>
            }) as PrepareNextTurn)
        } else {
            None
        };
        config.hooks.prepare_next_turn = handoff_hook;

        // 常驻路径内核端口接线（仅 resident Some 时装配；per-run spawn 路径无
        // 端口，收尾 pull-up 由 spawn 块自身编排）：
        // - `inbox`：内核端口桥（`ResidentInbox`）——claim/drain 取 steering
        //   分区续步，claim_next_turn 取 follow-up 条目开新轮（D-019）并刷新
        //   turn 覆盖槽，wait_idle 空闲挂起；
        // - `on_run_boundary`：内核空闲边界发射 `AgentEnd` 时触发记忆流水线
        //   （每 run 边界恰好一次，对齐 per-run 路径终态触发；panic/loop 错误
        //   分支由 `run_resident_once` 手动补触发）。
        if let Some(driver) = &resident {
            config.hooks.inbox = Some(Arc::new(resident::ResidentInbox::new(
                Arc::clone(driver),
                Arc::clone(handle),
            )) as Arc<dyn Inbox>);
            let memory_pipeline = self.memory_pipeline.clone();
            let workspace = handle.workspace_path.clone();
            let partition = Arc::clone(&handle.deps.partition);
            let sid = session_id.to_string();
            let busy = Arc::clone(&self.busy);
            config.hooks.on_run_boundary = Some(Arc::new(move |_boundary: RunBoundary| {
                let pipeline = memory_pipeline.clone();
                let workspace = workspace.clone();
                let partition = Arc::clone(&partition);
                let sid = sid.clone();
                let busy = Arc::clone(&busy);
                Box::pin(async move {
                    // 空闲边界 busy 清位（harness 设计语义：`on_run_boundary` 在
                    // driver 挂起/散场前执行 per-run 清理）：`Turn → ResidentIdle`
                    // ——run 仍存活（guard 未 drop、投递路径不变），但权威运行态
                    // 不再把空闲常驻误报为「turn 进行中」（前端刷新恢复会把
                    // 已完成轮次卡成永久「思考中」，缺陷报告 N8）。guard drop
                    // 仍兜底移除（panic / 错误 / 散场路径）。
                    busy.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(sid.clone(), BusyKind::ResidentIdle);
                    if let Some(pipeline) = &pipeline {
                        pipeline.on_run_finished(&partition, workspace, sid);
                    }
                }) as BoxFuture<'static, ()>
            }) as RunBoundaryHook);
        }

        // 已解析产物派生（门面入参直传 `resolved`；同一 provider 的 Arc 克隆，
        // 不新建第二个 provider 实例）。
        let resolved = crate::assembly::runtime_ports::resolved_model(&output.resolved);
        Ok(AssembledRun {
            prompts,
            context: output.context,
            config,
            cancel,
            resolved,
            sink,
        })
    }

    /// 会话启动钩子（SessionStart，M10c-3 sessions 主链路接线）：产出 meta 注入
    /// 段（label = `session_start`）与下轮预填输入（单次消费）。payload
    /// `{source, model, agent_type?}`；blocking 忽略；不发 `HookExecuted`。
    pub(crate) async fn run_session_start(
        handle: &SessionRunHandle,
        emit: &SessionEventEmitter,
        source: &str,
        model: &str,
        agent_type: Option<&str>,
    ) -> SessionStartHooksOutcome {
        let wiring = HookWiring::new(
            handle.hooks.clone(),
            Arc::clone(&handle.transcript),
            Arc::clone(emit),
        );
        wiring.session_start(source, model, agent_type).await
    }

    /// 常驻 driver 外层循环的下一条输入裁定（`run_resident_once` 前置消费）：
    /// pending_force 优先（强推受理时暂存，立即开新 run 消费，无队列条目无需
    /// journal 配对与侧表合并）；其次 [`take_pull_up_input`]（follow-up 优先，
    /// 其次 steering 滞留 meta run），携带 [`PullUpClaim`]（条目 id 供外层侧表
    /// 覆盖合并 + journal 配对 id 供 `record_injected`）；队列空时 goal 续跑
    /// 判定兜底（idle 收尾拉起独立请求序列，对齐 dsh `startsRequestSeries`；
    /// 竞争让行由队列非空分支保证——人类输入优先，goal 让行到下次 idle；
    /// 用户取消收口不进本判定，keepInbox）。`None` = 不拉起，外层挂起等投递。
    fn claim_next_run(
        &self,
        session_id: &str,
        queue: &crate::steering::SteeringQueue,
    ) -> Option<(RunInput, PullUpClaim)> {
        let handle = self.handle(session_id)?;
        if let Some(forced) = handle
            .pending_force
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            return Some((
                forced,
                PullUpClaim {
                    entry_id: None,
                    journal_ids: Vec::new(),
                },
            ));
        }
        take_pull_up_input(queue).or_else(|| {
            let goal = handle.goal.as_ref()?;
            let decision = goal.decide_pull_after_run();
            let input = goal_round_run_input(&decision)?;
            Some((
                input,
                PullUpClaim {
                    entry_id: None,
                    journal_ids: Vec::new(),
                },
            ))
        })
    }

    /// 强推输入待消费探测（`RunExit::Cancelled` 收口分支）：用户取消后
    /// keepInbox 不自动拉起，但强推受理暂存的 pending_force 必须立即消费。
    fn has_pending_force(&self, session_id: &str) -> bool {
        self.handle(session_id).is_some_and(|h| {
            h.pending_force
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
        })
    }

    /// 常驻 driver 单次 run 执行（外层循环消费端口）：busy 占位（guard 兜底
    /// panic）→ 装配（fresh sink）→ 活跃令牌槽 → `run_agent_loop_resident`
    /// 内核常驻循环。收口归类 [`resident::RunExit`]：用户取消 → `Cancelled`
    /// （含 panic / loop 错误收尾时取消已置位的场景——中止后 follow_up 条目
    /// 留队 keepInbox，driver 不得立即 claim 拉起新 run）；正常完成 / 虚假
    /// 唤醒 / panic / loop 错误（合成终态已进流）→ `Normal`。
    async fn run_resident_once(
        &self,
        driver: &Arc<resident::SessionResident>,
        input: RunInput,
    ) -> Result<resident::RunExit, String> {
        let sid = driver.session_id.clone();
        let Some(handle) = self.handle(&sid) else {
            return Err(format!("session {sid} handle missing"));
        };
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(sid.clone(), BusyKind::Turn);
        let cleanup = RunCleanupGuard {
            busy: Arc::clone(&self.busy),
            handle: Arc::clone(&handle),
            sid: sid.clone(),
        };
        let run_span = tracing::info_span!("session.run", session_id = %sid);
        if let Some(resolver) = &self.trace_anchor_resolver {
            if let Some(anchor) = resolver(&sid) {
                anchor.set_parent_of(&run_span);
            }
        }
        let AssembledRun {
            prompts,
            mut context,
            config,
            cancel,
            resolved,
            sink,
        } = self
            .assemble_run(&sid, &handle, input, Some(Arc::clone(driver)), None)
            .await?;
        *handle.active.lock().unwrap_or_else(PoisonError::into_inner) = Some(cancel.clone());
        let run = AssertUnwindSafe(driver::run_resident_loop(driver::ResidentRun {
            handle: &handle,
            prompts,
            context: &mut context,
            config: &config,
            cancel: &cancel,
            resolved: &resolved,
            sink: Arc::clone(&sink),
        }))
        .catch_unwind()
        .instrument(run_span)
        .await;
        let exit = match run {
            Err(payload) => {
                let detail = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic payload".into());
                tracing::error!(session_id = %sid, detail, "resident run panicked; emitting model_error terminal");
                emit_model_error_terminal(
                    &sink,
                    &config.model,
                    format!("run aborted by internal panic: {detail}"),
                );
                self.trigger_run_boundary_memory(&sid);
                if cancel.is_cancelled() {
                    resident::RunExit::Cancelled
                } else {
                    resident::RunExit::Normal
                }
            }
            Ok(Err(e)) => {
                tracing::error!(session_id = %sid, error = %e, "resident run failed before loop; emitting model_error terminal");
                emit_model_error_terminal(
                    &sink,
                    &config.model,
                    format!("run aborted by loop error: {e}"),
                );
                self.trigger_run_boundary_memory(&sid);
                if cancel.is_cancelled() {
                    resident::RunExit::Cancelled
                } else {
                    resident::RunExit::Normal
                }
            }
            Ok(Ok(output)) => {
                tracing::debug!(session_id = %sid, reason = ?output.reason, "resident run finished");
                if output.reason == TurnReason::Error {
                    // reactive 静默自愈（prompt_too_long 压缩续跑）；续跑收尾
                    // 由内核发射 AgentEnd，记忆经 `on_run_boundary` 钩子触发。
                    resident_self_heal(
                        &handle,
                        &sink,
                        &config,
                        &mut context,
                        &cancel,
                        &resolved,
                    )
                    .await;
                }
                if cancel.is_cancelled() {
                    resident::RunExit::Cancelled
                } else {
                    resident::RunExit::Normal
                }
            }
        };
        drop(cleanup);
        Ok(exit)
    }

    /// run 边界记忆触发（panic/loop 错误分支手动补触发；常规 AgentEnd 经
    /// `on_run_boundary` 钩子触发，fire-and-forget，失败静默）。
    fn trigger_run_boundary_memory(&self, session_id: &str) {
        let Some(pipeline) = &self.memory_pipeline else {
            return;
        };
        let Some(handle) = self.handle(session_id) else {
            return;
        };
        pipeline.on_run_finished(
            handle.deps.partition.as_ref(),
            handle.workspace_path.clone(),
            session_id.to_string(),
        );
    }

    /// 取消活跃 run：置位取消令牌 + 清未决审批表（忙碌表由 run 收尾统一清理）。
    /// 未注入队列保留（keepInbox，对齐 dsh 中断语义），随下一次 run 继续调度。
    /// 返回是否有活跃 run 被取消。
    pub fn cancel_run(&self, session_id: &str) -> bool {
        let Some(handle) = self.handle(session_id) else {
            return false;
        };
        let Some(token) = handle
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return false;
        };
        token.cancel();
        // keepInbox（对齐 dsh 中断语义）：中断保留未注入队列（steering / follow_up），
        // 条目随下一次 run 继续调度；前端 dock 提供 per-item 编辑/删除兜底。
        // 队列仅经注入（steering/follow_up source）、promote、显式取消路由排水，
        // 不存在静默丢弃路径。
        clear_pending(&self.pending, session_id);
        true
    }

    fn lock_handles(&self) -> MutexGuard<'_, HashMap<String, Arc<SessionRunHandle>>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_busy(&self) -> MutexGuard<'_, HashMap<String, BusyKind>> {
        self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Agent 节点结构化输出的合成工具名（PascalCase 对齐工具命名约定）。
pub const OUTPUT_TOOL_NAME: &str = "SubmitOutput";

/// 运行时工具面收敛（编排节点回合，[`RunInput`] 扩展字段驱动）：
/// 显式白名单优先（仅保留名单内工具）；否则黑名单剔除 + MCP server 白名单
/// 收敛；`output_tool` 追加合成 [`OUTPUT_TOOL_NAME`] 工具。`metadata` 与收敛
/// 后工具面对齐（审批元数据一致；`ToolMetadata::low` 对齐编排合成工具语义）。
fn apply_tool_face(
    tools: &mut Vec<Arc<dyn AgentTool>>,
    metadata: &mut HashMap<String, ava_harness::tools::ToolMetadata>,
    input: &RunInput,
) {
    if input.tool_allowlist.is_none()
        && input.blocked_tools.is_empty()
        && input.mcp_servers.is_none()
        && input.output_tool.is_none()
    {
        return;
    }
    if let Some(list) = &input.tool_allowlist {
        tools.retain(|t| list.contains(&t.definition().name));
    } else {
        // 允许的 MCP 工具名前缀（`mcp__<server>__`；tool_name(server, "") 恰为前缀）。
        let mcp_prefixes: Option<Vec<String>> = input.mcp_servers.as_ref().map(|servers| {
            servers
                .iter()
                .map(|s| ava_harness::mcp::tool_name(s, ""))
                .collect()
        });
        tools.retain(|t| {
            let name = t.definition().name;
            !input.blocked_tools.iter().any(|b| b == &name)
                && (!name.starts_with("mcp__")
                    || mcp_prefixes.as_ref().is_none_or(|prefixes| {
                        prefixes.iter().any(|p| name.starts_with(p.as_str()))
                    }))
        });
    }
    if let Some(schema) = &input.output_tool {
        metadata.insert(
            OUTPUT_TOOL_NAME.to_string(),
            ava_harness::tools::ToolMetadata::low("output"),
        );
        tools.push(Arc::new(SubmitOutputTool {
            schema: schema.clone(),
        }));
    }
    let names: std::collections::HashSet<String> =
        tools.iter().map(|t| t.definition().name).collect();
    metadata.retain(|name, _| names.contains(name));
}

/// 编排 Agent 节点的合成结构化输出工具（[`OUTPUT_TOOL_NAME`]）：参数 schema
/// 由节点输出声明生成，执行为无操作——参数已由 `ToolStarted` 事件捕获，返回
/// 确认文本使回合正常收束（对齐编排合成工具语义）。
struct SubmitOutputTool {
    schema: serde_json::Value,
}

impl AgentTool for SubmitOutputTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: OUTPUT_TOOL_NAME.into(),
            description: Some(
                "提交最终结构化输出。完成任务后必须调用本工具提交结果，参数字段与类型必须严格符合 schema。"
                    .into(),
            ),
            input_schema: self.schema.clone(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &tokio_util::sync::CancellationToken,
        _update: ToolProgressFn,
    ) -> futures_util::future::BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        Box::pin(async move {
            Ok(AgentToolResult::text("结构化输出已接收，本回合结束。"))
        })
    }
}

/// 文本块拼接（`turn_start.input` / steering 文本；多块 `\n` 连接）。
fn blocks_text(content: &[InputContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            InputContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
