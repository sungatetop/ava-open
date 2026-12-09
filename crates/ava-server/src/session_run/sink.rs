//! 复合事件汇（设计 `docs/ava-server/design/ava-m10-engine-removal-design.md` §4.3）。
//!
//! 单次 run 一个 [`RunSink`]：harness `AgentEvent` 流 → 复合处理，顺序对齐设计
//! （transcript 落盘 → WS 广播 → 子代理合成 → skill 观察）。
//! 本模块为事件发射序的唯一权威（M10b 集成测试按此对照）：
//!
//! - `TurnStart` 每 run 仅首个发射（harness 每 turn 都发），且**延后**
//!   到首个 user `MessageEnd` 落盘后发射，uuid 与 user item 同源（RFC R2）；
//! - 每 step（H1 step 化，对齐 dsh step/start·step/end）：`MessageEnd(Assistant)` →
//!   `UsageUpdated`（run 内累计，先）→ `AssistantMessage`（后，对齐 loop_step_run
//!   1.5 → 2 发射序）；`StepEnd` → `step_end`（finally 语义，每步都投影）；
//! - `ToolExecutionUpdate` → `tool_progress` 原样透传；
//! - `TurnEnd`（每 turn 一次）→ `turn_end{turn, reason}` 轻载荷投影（对齐
//!   dsh `turn/end` 成对语义）；
//! - `AgentEnd` → run 终态投影：内核 `TurnReason` 权威判定（Aborted → interrupted、
//!   Error → `model_error`、LimitReached → `max_turns_exceeded`、Completed →
//!   `completed`；宿主 cancel 令牌兜底取消竞态窗口），`run_end` 单帧携带
//!   outcome/reason/iterations/usage/context/errors（对齐 cc `result` 一帧说清，
//!   退役独立 `error` / `interrupted` 事件），result item 每 run 一条
//!   （`TranscriptBridge::record_run_result`，uuid 与 `run_end` 事件同源）。
//!
//! E3 转换收敛后本模块是内核 → 会话事件的**唯一转换点**，形态为一行一变体的
//! 派发表（[`RunSink::on_agent_event`]）：三档处理——① 无会话投影（内核节拍）；
//! ② 机械直通（字段直接搬，无会话语义）；③ 显式增强点（各有具名方法与文档：
//! uuid 血缘、delta 分解、投影序编排、注入配对、观察埋点）。新增内核事件只需
//! 在派发表加一行。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ava_harness::event::AgentEvent;
use ava_harness::message::{AgentMessage, StopReason};
use ava_harness::tools::ports::{SessionObserver, ToolOutcomeKind};
use ava_harness::{EventSink, StreamDelta, TurnReason};
use ava_providers::{ContentBlock, InputContentBlock};
use tokio_util::sync::CancellationToken;

use crate::bridges::subagent::{emit_subagent_started, SubagentEmitter};
use crate::bridges::transcript::TranscriptBridge;
use crate::sessions::continuation::GoalFollowUp;
use ava_harness::compaction::strategy::CompactionStrategy;
use ava_harness::tool::ToolPresentation;

use super::event::{ContextUsage, SessionEvent, UsageSnapshot};
use super::RunSource;

/// 会话事件广播端口（M10b 注入式；M10c 换 `broadcast::Sender<SessionEvent>`）。
pub type SessionEventEmitter = Arc<dyn Fn(&SessionEvent) + Send + Sync>;

/// 审批/提问未决事件表（键 = 会话 id）。M10b 本地形态；M10c 切换
/// `SessionRuntime.pending_approvals`（类型同步换 [`SessionEvent`]）。
pub type PendingTable = Mutex<HashMap<String, Vec<SessionEvent>>>;

/// 登记未决审批/提问事件（广播前调用；对齐 `sessions/approvals.rs` 语义）。
pub fn track_pending(table: &PendingTable, session_id: &str, event: &SessionEvent) {
    table
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(session_id.to_string())
        .or_default()
        .push(event.clone());
}

/// 清空会话未决表（run 终态收尾，残留均为陈旧条目）。
pub fn clear_pending(table: &PendingTable, session_id: &str) {
    table
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session_id);
}

/// 按工具名移除未决审批（`ToolEnd{is_error}` denied 形态兜底；引擎串行授权，
/// 工具名匹配足以覆盖，对齐 `sessions/approvals.rs::deny_pending_by_tool_name`）。
pub fn deny_pending_by_tool_name(table: &PendingTable, session_id: &str, tool_name: &str) {
    let mut pending = table.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(events) = pending.get_mut(session_id) {
        events.retain(|e| match e {
            SessionEvent::PermissionRequired { request } => request.tool_name != tool_name,
            _ => true,
        });
    }
}

/// 单次 run 的作用域字段（常驻循环下每次 run 边界轮换；首 run 由装配写入，
/// 后续 run 由包装 inbox 的 `claim_next_turn` 经 [`RunSink::begin_run`] 写入）。
pub(crate) struct RunScope {
    pub run_id: String,
    /// 主输入文本（`turn_start.input`；meta 轮为空）。
    pub input_text: String,
    pub source: RunSource,
    /// 主输入血缘 uuid（host 预生成，bridge `begin_user_sequence` 同值消费；
    /// meta 轮改用落盘 item 同源 uuid）。
    pub turn_uuid: String,
    /// run 首批 user 消息数（meta 注入 + 主输入；steering 注入在其后）。
    pub initial_user_count: usize,
    /// 本轮取消令牌（run 级；单层常驻下与 resident 令牌同源）。
    pub cancel: CancellationToken,
    /// 上下文快照窗口分母（模型感知生效输入窗口；per-run 轮换——模型切换
    /// run 时随 [`RunSink::begin_run`] 刷新，与压缩策略 / context-usage API
    /// 同口径）。
    pub max_window: u32,
    /// 本轮改动记录器（deliverables 一期；`None` = 未装配，零开销）。
    pub changes: Option<Arc<super::changes::TurnChangesRecorder>>,
}

/// run 静态上下文（host 一次性构造；per-run 字段经 [`RunScope`] 轮换）。
pub(crate) struct RunSinkCtx {
    pub session_id: String,
    /// per-run 作用域（run 边界经 [`RunSink::begin_run`] 轮换）。
    pub scope: Mutex<RunScope>,
    pub bridge: TranscriptBridge,
    pub emit: SessionEventEmitter,
    pub pending: Option<Arc<PendingTable>>,
    pub subagent: Option<SubagentEmitter>,
    pub skill: Option<Arc<dyn SessionObserver>>,
    /// 压缩策略钩子位（M10b2 接线；M10b1 恒 None）。上下文占用测量（F 单一
    /// 出口）经其 `measure()` 取数，无策略时回退 provider 实测口径。
    pub compaction: Option<Arc<CompactionStrategy>>,
    /// goal 续跑观察（M10c-3）：AgentEnd 终态写入 + run 收尾 TurnStats 投影
    /// 差值累积（资源闸门读数与 transcript 重放一致），follow-up poll 守卫链
    /// 输入（`None` = 未装配，零开销）。
    pub goal: Option<Arc<GoalFollowUp>>,
    /// 会话投影驱动器（投影契约 Phase 2）：run 收尾读取 TurnStats 视图差值
    /// 同步 goal 资源闸门（与 append 观察者共享同一驱动器实例）。
    pub projection: Arc<Mutex<crate::session_projection::SessionProjectionDriver>>,
    /// veto 等宿主已自行发射终态单帧的分支置位：抑制内核随后 AgentEnd 的
    /// 重复投影（取走一次，仅影响紧随的本次 AgentEnd）。
    pub suppress_agent_end: AtomicBool,
}

/// 可变映射状态。
#[derive(Default)]
struct SinkState {
    /// 本 run 终态尚未投影（run 开启位）：on_agent_end 投影后置 false；链式
    /// `begin_run` 仅在开启位为真时补闭合投影（空闲边界 / finish 路径内核已
    /// 发 AgentEnd，不再重复闭合）。
    run_open: bool,
    /// harness `TurnStart` 已见（待首个 user 落盘后发射）。
    pending_turn_start: bool,
    /// `turn_start` 已发射（每 run 一次；continue 续跑不再发）。
    turn_started: bool,
    /// 当前 turn 序号（harness `TurnStart` 每 turn 更新；skill 观察与
    /// `run_end.iterations`（完成 turn 数，对齐 cc `num_turns`）取值）。
    turn: u32,
    /// run 首批 user 消息剩余数（>0 为 meta/主输入，0 后为 steering 注入）。
    initial_user_left: usize,
    /// 首批首条 user 落盘 item 的 uuid（meta 轮 `turn_start` 同源取值）。
    first_initial_user_uuid: Option<String>,
    /// 最后一次模型错误文本（run 终态 result error 落盘用）。
    last_error: Option<String>,
    /// prompt_too_long 静默自愈待办（M4）：窗口覆盖与溢出闩已写、审计已落盘，
    /// 但不发错误终态——on_agent_end 吞本段终态，编排层 take 后压缩续跑，
    /// 成功则单终态 completed（轮级合并）。
    pending_self_heal: Option<String>,
    usage: UsageSnapshot,
    last_context: Option<ContextUsage>,
    /// 流式工具参数生成中的 index → call_id 映射（`ToolCallStart` 登记，
    /// `MessageEnd` 清空）。
    stream_tool_ids: HashMap<usize, String>,
    /// 流式工具参数累计字符数（call_id → chars；`ToolCallDelta` 累计）。
    stream_tool_chars: HashMap<String, u64>,
}

/// 复合事件汇（单 run 一实例，经 [`RunSink::sink`] 转成 harness `EventSink`）。
pub(crate) struct RunSink {
    pub(crate) ctx: RunSinkCtx,
    state: Mutex<SinkState>,
}

impl RunSink {
    pub(crate) fn new(ctx: RunSinkCtx) -> Arc<Self> {
        let initial_user_left = ctx
            .scope
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .initial_user_count;
        Arc::new(Self {
            ctx,
            state: Mutex::new(SinkState {
                initial_user_left,
                run_open: true,
                ..Default::default()
            }),
        })
    }

    /// run 边界作用域轮换（常驻循环下每次 run 起始调用）：写入新作用域并
    /// 重置 per-run 可变状态（turn 计数 / 首批注入余量 / 错误缓存 / usage /
    /// 流式工具映射），使单一 RunSink 承载跨 run 轮换。
    pub(crate) fn begin_run(&self, scope: RunScope) {
        // 链式闭合：链式续轮（turn 边界 claim 非空）内核不发 AgentEnd，前一
        // run 的 `run_end` 投影由本方法补齐（该 run 已正常走完 TurnEnd，按
        // completed 收口）。空闲边界 / finish 路径内核已发 AgentEnd（开启位已
        // 置 false），不重复闭合。
        if self.lock().run_open {
            self.project_run_end(TurnReason::Completed);
        }
        let initial_user_left = scope.initial_user_count;
        *self
            .ctx
            .scope
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = scope;
        *self.lock() = SinkState {
            initial_user_left,
            run_open: true,
            ..Default::default()
        };
    }

    /// 取走 AgentEnd 投影抑制标志（veto 分支已自行发射终态单帧时置位；
    /// 取走 true 则本段 on_agent_end 跳过全部终态投影）。
    pub(crate) fn take_suppress_agent_end(&self) -> bool {
        self.ctx.suppress_agent_end.swap(false, Ordering::SeqCst)
    }

    /// 终态旁路收口（宿主不经 sink 投影直接发射终态单帧时调用，如
    /// `emit_model_error_terminal` panic/自愈失败收口）：闭 run 开启位，
    /// 下一次 [`Self::begin_run`] 不误判链式闭合。幂等（已闭合为 no-op）。
    pub(crate) fn close_run(&self) {
        self.lock().run_open = false;
    }

    fn lock(&self) -> MutexGuard<'_, SinkState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn scope(&self) -> MutexGuard<'_, RunScope> {
        self.ctx
            .scope
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// harness `EventSink` 视图（与 transcript 桥等消费方复合共用）。
    pub(crate) fn sink(self: &Arc<Self>) -> EventSink {
        let this = Arc::clone(self);
        Arc::new(move |event| this.on_agent_event(event))
    }

    /// 取走 prompt_too_long 静默自愈待办（编排层压缩续跑入口；取走 None 即按
    /// 常规终态判定——on_agent_end 仅 peek 不取，保证编排层能拿到原文）。
    pub(crate) fn take_pending_self_heal(&self) -> Option<String> {
        self.lock().pending_self_heal.take()
    }

    fn emit_session(&self, event: SessionEvent) {
        (self.ctx.emit)(&event);
    }

    /// 终态 item 落盘后投影下发（单一投影）：经与 reload 同源的
    /// `item_to_message` 投影出 MessageDto，以 `message_upserted` 发射。
    /// `uuid` 为 `record_event` 返回值——None（不落盘/不投影）时跳过。
    fn emit_projected(&self, uuid: &Option<String>) {
        if uuid.is_none() {
            return;
        }
        if let Some(dto) = self.ctx.bridge.project_last_appended(&self.ctx.session_id) {
            self.emit_session(SessionEvent::Message { message: dto });
        }
    }

    /// `turn_start` 血缘 uuid 取值（两条发射路径共用）：user / butler / retry
    /// 来源取主输入预生成血缘值；meta 来源取首个 user 落盘 item 同源值，缺省
    /// 回退主输入值。
    fn turn_start_uuid(&self, meta_uuid: Option<&str>) -> String {
        let scope = self.scope();
        match scope.source {
            RunSource::User | RunSource::Butler | RunSource::Delegated | RunSource::Retry => {
                scope.turn_uuid.clone()
            }
            RunSource::Meta => meta_uuid.unwrap_or(&scope.turn_uuid).to_string(),
        }
    }

    /// 发射 `turn_start`（每 run 一次；TurnStart 直发与首个 user 落盘消费
    /// 两条路径共用，uuid 取值见 [`Self::turn_start_uuid`]）。
    fn emit_turn_start(&self, uuid: String) {
        let scope = self.scope();
        self.emit_session(SessionEvent::TurnStart {
            input: scope.input_text.clone(),
            uuid,
            run_id: scope.run_id.clone(),
            source: scope.source.as_str().to_string(),
        });
    }

    /// 主循环事件复合处理（发射序锚点见模块文档）。
    ///
    /// E3 转换收敛后的形态：**一行一变体的派发表**——机械直通臂就地构造
    /// 会话事件（字段直接搬，无会话语义），需增强的臂一律委托具名方法
    /// （uuid 血缘 / delta 分解 / 投影序编排 / 注入配对 / 观察埋点）。新增
    /// 内核事件只需在此加一行。
    fn on_agent_event(&self, event: AgentEvent) {
        match event {
            // ============ 无会话投影（内核内部节拍） ============
            AgentEvent::AgentStart
            | AgentEvent::StepStart { .. }
            | AgentEvent::MessageStart { .. } => {}

            // ============ 机械直通（字段直接搬，无增强） ============
            AgentEvent::ProviderRetrying {
                attempt,
                max_retries,
                delay_ms,
                reason,
            } => {
                self.emit_session(SessionEvent::ProviderRetrying {
                    attempt,
                    max_retries,
                    delay_ms,
                    reason,
                });
            }
            AgentEvent::ToolExecutionUpdate {
                tool_call_id,
                partial,
            } => {
                // 工具执行进度透传（对齐 cc `tool_progress`；live-only）。
                self.emit_session(SessionEvent::ToolProgress {
                    call_id: tool_call_id,
                    partial: partial.text,
                });
            }
            AgentEvent::StepEnd { turn, step, usage } => {
                // 步结束（finally 语义，每步都投影——错误/取消步同样发射；
                // `usage` 为本步 assistant 用量）。
                self.emit_session(SessionEvent::StepEnd {
                    turn,
                    step,
                    usage: UsageSnapshot::from(&usage),
                });
            }
            AgentEvent::TurnEnd { turn, reason } => {
                // 单轮收口轻载荷投影（每 turn 一次，对齐 dsh `turn/end`）；
                // run 级终态由 AgentEnd 臂的 `run_end` 权威携带。
                self.emit_session(SessionEvent::TurnEnd { turn, reason });
                // 本轮改动 turn 收口（对齐 dsh `agent/turn-stopping` 记录时机，
                // 早于 run 终态）：先同步 seal 捕获缓冲（防下一 turn 的 capture
                // 混入），再异步记录；同 turn 后续记录覆盖前值（store 原位替换）。
                // 作用域字段一次性取出——edition 2021 下 if-let scrutinee 的
                // 临时锁守卫存活到块尾，块内再取 scope 会自死锁。
                let (recorder, turn_uuid) = {
                    let scope = self.scope();
                    (scope.changes.clone(), scope.turn_uuid.clone())
                };
                if let Some(recorder) = recorder {
                    recorder.seal_captures();
                    self.spawn_changes_finish(recorder, turn_uuid);
                }
            }

            // ============ 显式增强点（各有会话语义，见各自方法文档） ============
            AgentEvent::TurnStart { turn } => self.on_turn_start(turn),
            AgentEvent::MessageUpdate { delta, .. } => self.on_stream_delta(delta),
            AgentEvent::MessageEnd { message } => self.on_message_end(message),
            AgentEvent::ToolExecutionStart {
                turn,
                step,
                ref tool_call_id,
                ref tool_name,
                ref args,
            } => self.on_tool_start(turn, step, tool_call_id, tool_name, args),
            AgentEvent::ToolExecutionEnd {
                turn,
                step,
                ref tool_call_id,
                ref tool_name,
                ref result,
                is_error,
            } => self.on_tool_end(turn, step, tool_call_id, tool_name, result, is_error),
            AgentEvent::AgentEnd { reason, .. } => self.on_agent_end(reason),
        }
    }

    /// TurnStart：轮号推进 + `turn_start` 延迟发射（增强点——投影序编排）。
    ///
    /// 轮输入公告先于 TurnStart（harness 零 poll 新时序：turn 边界先落位
    /// 输入再发事件）。首批 user 已全部落盘下发时直接发射；否则挂起，待
    /// 首个 user 落盘发射——`turn_start` 恒在输入段之后。已发射或已挂起
    /// 则忽略（continue 续跑 / turn 2+ 每 turn 都发）。
    fn on_turn_start(&self, turn: u32) {
        let emit_now = {
            let mut state = self.lock();
            state.turn = turn;
            if state.turn_started || state.pending_turn_start {
                false
            } else if state.initial_user_left == 0 {
                state.turn_started = true;
                true
            } else {
                state.pending_turn_start = true;
                false
            }
        };
        if emit_now {
            let meta_uuid = self.lock().first_initial_user_uuid.clone();
            self.emit_turn_start(self.turn_start_uuid(meta_uuid.as_deref()));
        }
    }

    /// MessageUpdate：`StreamDelta` 分解为 delta 族会话事件（增强点）。
    ///
    /// 一条内核事件扇出四类 wire 事件——正文 / 思考 / 工具参数生成开始 /
    /// 工具参数增量；后两者需 `index → call_id` 映射与调用内字符累计
    /// （`ToolCallStart` 登记、`MessageEnd` 清空）。
    fn on_stream_delta(&self, delta: StreamDelta) {
        match delta {
            StreamDelta::Text { text } => {
                self.emit_session(SessionEvent::AssistantDelta { text });
            }
            StreamDelta::Thinking { thinking } => {
                self.emit_session(SessionEvent::ReasoningDelta { text: thinking });
            }
            StreamDelta::ToolCallStart { index, id, name } => {
                {
                    let mut state = self.lock();
                    state.stream_tool_ids.insert(index, id.clone());
                    state.stream_tool_chars.remove(&id);
                }
                self.emit_session(SessionEvent::ToolCallStart { call_id: id, name });
            }
            StreamDelta::ToolCallInput {
                index,
                partial_json,
            } => {
                let call_id = self.lock().stream_tool_ids.get(&index).cloned();
                if let Some(call_id) = call_id {
                    let chars = {
                        let mut state = self.lock();
                        let entry = state.stream_tool_chars.entry(call_id.clone()).or_insert(0);
                        *entry += partial_json.chars().count() as u64;
                        *entry
                    };
                    self.emit_session(SessionEvent::ToolCallDelta {
                        call_id,
                        delta: partial_json,
                        chars,
                    });
                }
            }
            StreamDelta::BlockStop { .. } => {}
        }
    }

    /// ToolExecutionStart：`ToolStart` 投影 + 三处观察埋点（增强点）。
    ///
    /// skill 工具观察 / 文件改动捕获（每路径首次）/ 子代理边界合成，均为
    /// 可选装配——未接线时零开销。
    fn on_tool_start(
        &self,
        turn: u32,
        step: u32,
        call_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) {
        self.emit_session(SessionEvent::ToolStart {
            turn,
            step,
            call_id: call_id.to_string(),
            name: name.to_string(),
            args: args.clone(),
        });
        // 埋点 3：工具开始观察。
        if let Some(skill) = &self.ctx.skill {
            skill.on_tool_start(&self.ctx.session_id, turn as u64, name, args);
        }
        // 文件修改工具执行前捕获（每路径首次；未装配时零开销）。
        if let Some(recorder) = &self.scope().changes {
            recorder.capture(name, args);
        }
        // 子代理边界合成（Started；无接线时零开销）。
        if let Some(emitter) = &self.ctx.subagent {
            emit_subagent_started(name, emitter);
        }
    }

    /// MessageEnd：user（首批序列 / steering 注入）与 assistant（usage + 消息）。
    fn on_message_end(&self, message: AgentMessage) {
        // 消息流落定：流式工具参数的 index→call_id 映射仅单条消息流内有效，
        // 随消息结束清空（Error/Aborted 早退路径同样覆盖）。
        {
            let mut state = self.lock();
            state.stream_tool_ids.clear();
            state.stream_tool_chars.clear();
        }
        match message {
            AgentMessage::User(u) => {
                let text = user_text(&u.content);
                let is_meta = u.meta;
                // 队列溯源 id（steering/follow-up 注入携带；直接发送为 None）。
                let queue_id = u.queue_id.clone();
                let uuid = self.ctx.bridge.record_event(&AgentEvent::MessageEnd {
                    message: AgentMessage::User(u),
                });
                // user item 落盘即投影下发（attachments / agent_name 随行）。
                self.emit_projected(&uuid);
                // turn_start 发射（两条路径）：TurnStart 先到且首批 user 已
                // 全部下发 → 直发；否则挂起，此处首个 user 落盘发射（输入段
                // 先于 turn_start 的投影序恒成立）；meta 轮 uuid 取落盘 item
                // 同源值。
                let should_emit_turn_start = {
                    let mut state = self.lock();
                    let pending = state.pending_turn_start;
                    if pending {
                        state.pending_turn_start = false;
                        state.turn_started = true;
                    }
                    pending
                };
                if should_emit_turn_start {
                    self.emit_turn_start(self.turn_start_uuid(uuid.as_deref()));
                }
                // 首批序列：meta 消息不观察；主输入观察（仅 user 来源）。
                // 之后的 user 消息 = steering / follow-up 注入 → InputInjected
                // （uuid 与落盘 item 同源；id 取 `UserMessage::queue_id`，与
                // `InputQueued` 事件同源配对）。
                let initial = {
                    let mut state = self.lock();
                    if state.initial_user_left > 0 {
                        if state.first_initial_user_uuid.is_none() {
                            state.first_initial_user_uuid = uuid.clone();
                        }
                        state.initial_user_left -= 1;
                        Some((state.initial_user_left == 0, state.turn))
                    } else {
                        None
                    }
                };
                match initial {
                    Some((true, turn)) if matches!(self.scope().source, RunSource::User) => {
                        if let Some(skill) = &self.ctx.skill {
                            skill.on_user_message(&self.ctx.session_id, turn as u64, &text);
                        }
                    }
                    Some(_) => {}
                    None => {
                        // meta 注入（goal steering 等引擎自主消息）对齐
                        // claude-code isMeta：落盘、进模型上下文，但不作为
                        // 用户输入广播（前端不渲染气泡）。
                        if !is_meta {
                            // 队列条目注入：journal 配对落盘（injected）+
                            // 带真实 id 广播（与 `InputQueued` 同源，气泡
                            // queued → injected 状态机归位）。
                            if let Some(id) = &queue_id {
                                super::queue_journal::record_injected(&self.ctx.bridge, id);
                            }
                            self.emit_session(SessionEvent::InputInjected {
                                id: queue_id.unwrap_or_default(),
                                text,
                                uuid: uuid.unwrap_or_default(),
                            });
                        }
                    }
                }
            }
            AgentMessage::Assistant(a) => {
                let is_error = matches!(a.stop_reason, StopReason::Error);
                let aborted = matches!(a.stop_reason, StopReason::Aborted);
                if is_error || aborted {
                    // Error/Aborted 落定：不落 assistant item、不累计用量、不发
                    // 独立错误事件——错误详情记入 last_error，run 终态经
                    // `run_end{outcome:"model_error", errors:[…]}` 单帧携带（内核
                    // 错误收口紧随其后，无即时性损失；中断进 outcome=interrupted）。
                    if is_error {
                        let message = a.error_message.unwrap_or_default();
                        // 溢出自愈接线（reactive，对齐 dsh maxOverflowRetries）：
                        // prompt_too_long 类错误 → 解析 provider 报文中的真值窗口
                        // 写入覆盖（分母/阈值即刻校准）+ 落盘自愈审计（重启后分母
                        // 连续）+ 置溢出闩（下次请求门控无条件走压缩管线）。
                        // 静默自愈（M4）：解析成功时挂起待办并吞掉本段终态——不发
                        // 错误终态，编排层 take 后压缩续跑，成功则单终态 completed
                        // （轮级合并）；解析失败回退显式错误终态，重试由 goal 续跑 /
                        // 用户重发承接。
                        if ava_harness::compaction::is_prompt_too_long_error(&message) {
                            if let Some(compaction) = &self.ctx.compaction {
                                if let Some(limit) =
                                    ava_harness::compaction::parse_input_limit_from_error(
                                        &message,
                                        compaction.output_reserve(),
                                    )
                                {
                                    compaction.set_window_override(limit);
                                    self.ctx.bridge.append_audit(
                                        "window_override",
                                        &serde_json::to_string(
                                            &ava_harness::compaction::WindowOverrideRecord {
                                                model: crate::utils::bare_model(&a.model)
                                                    .to_string(),
                                                window: limit,
                                            },
                                        )
                                        .unwrap_or_default(),
                                    );
                                    compaction.mark_overflow();
                                    self.lock().pending_self_heal = Some(message);
                                    return;
                                }
                                compaction.mark_overflow();
                            }
                        }
                        {
                            let mut state = self.lock();
                            state.last_error = Some(message);
                            // 错误轮无实测 usage（请求被拒，assistant 不落盘不累计）：
                            // 测量（F 单一出口）的账面投影即失败请求的真实表面规模
                            // （base64 图按字节/4 计价入账），result item / 占比 pill
                            // 反映实况，杜绝「9% 假象」误导用户继续追加请求。
                            if let Some(measure) =
                                self.ctx.compaction.as_ref().and_then(|c| c.measure())
                            {
                                state.last_context = Some(measure.into());
                            }
                        }
                    }
                    return;
                }
                // 落盘（同源 uuid）→ 投影下发 → UsageUpdated（先）→ AssistantMessage（后）。
                let uuid = self.ctx.bridge.record_event(&AgentEvent::MessageEnd {
                    message: AgentMessage::Assistant(a.clone()),
                });
                self.emit_projected(&uuid);
                // run 内用量累计（换算口径见 `UsageSnapshot: From<&Usage>`）。
                let usage = {
                    let mut state = self.lock();
                    state.usage += &a.usage;
                    state.usage
                };
                // 账本接线（阶段 A1b）：先采样实测、再入账本消息（时序约定见
                // harness meter 模块文档——锚定「该次请求看到的表面」）。
                if let Some(compaction) = &self.ctx.compaction {
                    compaction.record_assistant(&AgentMessage::Assistant(a.clone()), &a.usage);
                }
                // 上下文占用测量（F 单一出口）：本条 assistant 已入账后取数——
                // 投影含本条消息价，显示 = 门控同一数。无压缩策略（测试装配）
                // 回退 provider 实测口径。
                let context = self
                    .ctx
                    .compaction
                    .as_ref()
                    .and_then(|c| c.measure())
                    .map_or_else(
                        || self.snapshot_from_used(a.usage.context_tokens()),
                        Into::into,
                    );
                self.lock().last_context = Some(context);
                self.emit_session(SessionEvent::UsageUpdated {
                    usage,
                    context: Some(context),
                });
                let text = assistant_text(&a.content);
                let tool_calls: Vec<String> = a
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolUse { name, .. } => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                // Length 截断且无可见内容（仅 thinking/空、无工具调用）判定先于
                // AssistantMessage 发射（tool_calls 随事件 move）。
                let truncated =
                    a.stop_reason == StopReason::Length && text.is_empty() && tool_calls.is_empty();
                self.emit_session(SessionEvent::AssistantMessage {
                    text: text.clone(),
                    tool_calls,
                    uuid: uuid.unwrap_or_default(),
                });
                // 截断警示 notice（落盘 + 实时广播双通道）：
                // 输出预留被 thinking 烧光时正文零产出、无工具调用，旧路径静默
                // 完成——用户无从感知，todo 等面板失同步即此形态。
                if truncated {
                    let text = "输出已达上限被截断：本次请求仅产出思考内容，无有效回复".to_string();
                    let uuid = self.ctx.bridge.append_audit("turn_truncated", &text);
                    self.emit_session(SessionEvent::Notice {
                        kind: "turn_truncated".to_string(),
                        text,
                        uuid,
                        usage: None,
                    });
                }
                // 埋点 2：助手消息观察（纯工具调用轮文本为空跳过）。
                if !text.is_empty() {
                    if let Some(skill) = &self.ctx.skill {
                        let turn = self.lock().turn as u64;
                        skill.on_assistant_message(&self.ctx.session_id, turn, &text);
                    }
                }
            }
            // Custom/ToolResult 落定：桥按权威边界处理（ToolResult 权威事件是
            // ToolExecutionEnd，此处防双写——设计 §4.1）。
            other => {
                let uuid = self
                    .ctx
                    .bridge
                    .record_event(&AgentEvent::MessageEnd { message: other });
                // Custom → notice item 落盘即投影下发。
                self.emit_projected(&uuid);
            }
        }
    }

    /// ToolExecutionEnd：落盘 → ToolFinished（denied 判定 + pending 清表）→
    /// skill 观察 → 子代理合成。
    fn on_tool_end(
        &self,
        turn: u32,
        step: u32,
        call_id: &str,
        tool_name: &str,
        result: &ava_harness::AgentToolResult,
        is_error: bool,
    ) {
        let text = assistant_text(&result.content);
        let denied = is_error && text == "denied by user";
        let uuid = self.ctx.bridge.record_event(&AgentEvent::ToolExecutionEnd {
            turn,
            step,
            tool_call_id: call_id.to_string(),
            tool_name: tool_name.to_string(),
            result: result.clone(),
            is_error,
        });
        // tool_result item 落盘即投影下发（images / tool_args 血缘反查随行）。
        self.emit_projected(&uuid);
        self.emit_session(SessionEvent::ToolEnd {
            turn,
            step,
            call_id: call_id.to_string(),
            name: tool_name.to_string(),
            is_error,
            // error 轮 reason=结果文本；denied 轮
            // reason=阻断 reason、result=None。
            reason: if is_error { Some(text.clone()) } else { None },
            result: if denied { None } else { Some(text.clone()) },
            uuid: uuid.unwrap_or_default(),
        });
        // denied 兜底清表（审批超时/通道关闭以 Deny 收场的路径）。
        if denied {
            if let Some(pending) = &self.ctx.pending {
                deny_pending_by_tool_name(pending, &self.ctx.session_id, tool_name);
            }
        }
        // presentation 声明制（设计 §6.1-3 / S7）：工具结果自带展示载荷声明，
        // 宿主按声明派生领域事件 / 用量归集（todo_updated / deliverables_presented /
        // 子代理族），不再特判工具名。失败/被拒结果无声明（声明由工具成功路径给出）。
        if let Some(raw) = result.details.get("presentation") {
            match serde_json::from_value::<Vec<ToolPresentation>>(raw.clone()) {
                Ok(declarations) => self.apply_presentation(&declarations),
                Err(e) => tracing::warn!("presentation 声明解析失败（忽略）: {e}"),
            }
        }
        // 埋点 4：工具结果观察（执行侧已知 is_error；Interrupted 类别由取消
        // 竞速路径覆盖——run 终止后不再产生新结果）。
        if let Some(skill) = &self.ctx.skill {
            skill.on_tool_result(
                &self.ctx.session_id,
                turn as u64,
                tool_name,
                &text,
                if is_error {
                    ToolOutcomeKind::Failure
                } else {
                    ToolOutcomeKind::Success
                },
            );
        }
    }

    /// presentation 声明 → 领域事件 / 用量归集（meta 声明制的宿主侧通用机制）。
    fn apply_presentation(&self, declarations: &[ToolPresentation]) {
        for declaration in declarations {
            match declaration {
                ToolPresentation::Todos { todos } => {
                    self.emit_session(SessionEvent::TodoUpdated {
                        todos: todos.clone(),
                    });
                }
                ToolPresentation::Deliverables { files } => {
                    // 交付坐标解析失败不阻塞（仅记录坐标，live-only）。
                    match serde_json::from_value::<Vec<super::event::PresentedFileRef>>(
                        serde_json::Value::Array(files.clone()),
                    ) {
                        Ok(files) => self.emit_session(SessionEvent::DeliverablesPresented {
                            turn_uuid: self.scope().turn_uuid.clone(),
                            files,
                        }),
                        Err(e) => tracing::warn!("交付坐标解析失败（不阻塞）: {e}"),
                    }
                }
                ToolPresentation::SubagentDone {
                    label,
                    result,
                    agent_id,
                } => {
                    if let Some(emitter) = &self.ctx.subagent {
                        emitter(&SessionEvent::SubagentDone {
                            label: label.clone(),
                            result: result.clone(),
                            agent_id: agent_id.clone(),
                        });
                    }
                }
                ToolPresentation::TaskCreated { task_id, kind } => {
                    if let Some(emitter) = &self.ctx.subagent {
                        emitter(&SessionEvent::TaskCreated {
                            task_id: task_id.clone(),
                            kind: kind.clone(),
                        });
                    }
                }
                ToolPresentation::TaskEnd {
                    task_id,
                    outcome,
                    error,
                } => {
                    if let Some(emitter) = &self.ctx.subagent {
                        emitter(&SessionEvent::TaskEnd {
                            task_id: task_id.clone(),
                            outcome: outcome.clone(),
                            error: error.clone(),
                        });
                    }
                }
                // 子代理用量归集（P1-2）：折算进主会话 run 内累计（后续
                // UsageUpdated / TurnEnd 随之体现）。goal 计账不走此路——
                // 锚点口径的 TurnStats 投影只测主会话 transcript 的上下文
                // 增长，边车会话消耗无法从主 transcript 观测（投影契约
                // Phase 2 口径决策）。
                ToolPresentation::SubagentUsage {
                    input_tokens,
                    output_tokens,
                    cost_usd,
                } => {
                    let mut state = self.lock();
                    state.usage.input_tokens += input_tokens;
                    state.usage.output_tokens += output_tokens;
                    state.usage.cost_usd += cost_usd;
                }
            }
        }
    }

    /// AgentEnd：run 终态投影（内核 `TurnReason` 权威）→ result item（每 run 一条）
    /// → `run_end` 单帧 → 收尾。
    fn on_agent_end(&self, reason: TurnReason) {
        // veto 等宿主已自行发射终态单帧的分支：抑制本次内核 AgentEnd 的重复
        // 终态投影（取走一次，仅影响紧随的本次 AgentEnd）。run 语义已由宿主
        // 单帧收尾，闭 run 开启位——下一次 `begin_run` 不误判链式闭合。
        if self.take_suppress_agent_end() {
            self.lock().run_open = false;
            return;
        }
        // 静默自愈（M4）：prompt_too_long 待办未决 → 吞本段终态（不发
        // run_end/result、不写 goal 观察、不清未决表），编排层 take 后压缩续跑，
        // 终态由续跑段合并判定。仅 peek 不取走，保证编排层能拿到原文。
        if self.lock().pending_self_heal.is_some() {
            return;
        }
        self.project_run_end(reason);
        // 终态已投影：关闭 run 开启位（后续链式 begin_run 不再重复闭合）。
        self.lock().run_open = false;
    }

    /// run 终态投影主体（内核 AgentEnd 与链式 `begin_run` 闭合共用）：
    /// result item（每 run 一条）→ `run_end` 单帧 → 收尾。终态来源两路——
    /// 内核 AgentEnd（TurnReason 权威）与链式闭合（completed，见
    /// [`Self::begin_run`]）；busy 清理等宿主侧收尾不经此方法（宿主
    /// `on_run_boundary` 钩子只随内核 AgentEnd 触发）。
    fn project_run_end(&self, reason: TurnReason) {
        let (last_error, iterations, usage, context) = {
            let state = self.lock();
            (
                state.last_error.clone(),
                state.turn,
                state.usage,
                state.last_context,
            )
        };
        let (run_id, turn_uuid, changes) = {
            let scope = self.scope();
            (
                scope.run_id.clone(),
                scope.turn_uuid.clone(),
                scope.changes.clone(),
            )
        };
        let is_cancelled = self.scope().cancel.is_cancelled();
        // 终态投影：内核 TurnReason 权威（Aborted/Error/LimitReached/Completed），
        // 宿主 cancel 令牌兜底取消竞态窗口（自然收口后取消 → interrupted，
        // 与既有语义一致）。
        let outcome = if is_cancelled {
            "interrupted"
        } else {
            match reason {
                TurnReason::Aborted => "interrupted",
                TurnReason::Error => "model_error",
                TurnReason::LimitReached => "max_turns_exceeded",
                TurnReason::Completed => "completed",
            }
        };
        // goal 续跑守卫链输入：终态在 run 收尾写入、下一 run 的 follow-up
        // poll 读取——错误/
        // 中断 run 不触发 poll，唯有此处写入才能让熔断/中断停续跨 run 生效。
        if let Some(goal) = &self.ctx.goal {
            goal.observe_turn_status(outcome);
        }
        // result item 每 run 一条（uuid 与 run_end 事件同源）。错误详情随
        // `model_error` 终态落盘（对齐 claude-code result item `errors[]`），
        // 恢复后可展示真实报文。
        let error = if outcome == "model_error" {
            last_error
        } else {
            None
        };
        // TurnStats 投影快照（落盘前）：与落盘后的视图差值即本 run 的资源增量。
        let stats_before = self
            .ctx
            .projection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .turn_stats_view();
        let uuid = self
            .ctx
            .bridge
            .record_run_result(outcome, context, error.as_deref());
        // goal 资源闸门同步（投影契约 Phase 2）：result item 落盘已由投影观察者
        // 折叠，before/after 视图差值经 `observe_turn_stats` 累积（saturating_sub
        // 防视图回退）——读数与 transcript 重放一致，goal.json 丢失后可由
        // goal_change 事件流重建。此处不持 transcript 锁（record_run_result
        // 已返回），与观察者路径的 transcript → driver 锁序无环。
        if let Some(goal) = &self.ctx.goal {
            let stats_after = self
                .ctx
                .projection
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .turn_stats_view();
            goal.observe_turn_stats(
                stats_after
                    .turns_executed
                    .saturating_sub(stats_before.turns_executed),
                stats_after
                    .tokens_used
                    .saturating_sub(stats_before.tokens_used),
            );
        }
        // 中断终态 marker（R2）：interrupted result item 投影为「任务已手动终止」
        // notice，经 message_upserted 下发——与 reload 同源投影（item_to_message），
        // 轮尾终止标记 live/reload 单源。emit 紧随落盘，防后续 append 挪动
        // project_last_appended 的「末条」基准。
        if outcome == "interrupted" {
            self.emit_projected(&Some(uuid.clone()));
        }
        self.emit_session(SessionEvent::RunEnd {
            run_id,
            outcome: outcome.to_string(),
            reason: Some(reason),
            iterations,
            usage,
            context,
            errors: error.map(|e| vec![e]),
            uuid,
        });
        // 埋点 6：turn 结束（实现方异步调度）。
        if let Some(skill) = &self.ctx.skill {
            skill.on_turn_end(&self.ctx.session_id, iterations as u64);
        }
        // 收尾清未决表（残留均为陈旧条目）。
        if let Some(pending) = &self.ctx.pending {
            clear_pending(pending, &self.ctx.session_id);
        }
        // 本轮改动 run 终态对账（对齐 dsh `turn/end` 兜底记录）：turn 收口已
        // 记录且工作树未再变化时 recorder 内部跳过（不重发事件）；中断/错误
        // run 未经 TurnEnd 收口的兜底记录。
        if let Some(recorder) = changes {
            self.spawn_changes_finish(recorder, turn_uuid);
        }
    }

    /// 本轮改动收尾发射（turn 收口与 run 终态对账共用）：异步记录（基线等待
    /// 与快照在任务内完成，不阻塞收口），记录成功后宣告事件（emit 可能晚于
    /// `turn_end` / `run_end` 到达，前端按 turn_uuid 归位，不依赖流序）。
    /// 无 runtime 的测试环境跳过。
    fn spawn_changes_finish(
        &self,
        recorder: Arc<super::changes::TurnChangesRecorder>,
        turn_uuid: String,
    ) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let emit = Arc::clone(&self.ctx.emit);
            tokio::spawn(async move {
                if let Some(seq) = recorder.finish().await {
                    emit(&SessionEvent::WorkspaceChanges { turn_uuid, seq });
                }
            });
        }
    }

    /// 按给定 used_tokens 构造快照（分母 = 当前 run 作用域 [`RunScope::max_window`]；
    /// 无压缩策略装配时的回退口径，正常路径走策略 `measure()` 单一出口）。
    fn snapshot_from_used(&self, used: u32) -> ContextUsage {
        let max = self.scope().max_window;
        ContextUsage {
            used_tokens: used,
            max_tokens: max,
            used_percent: ava_harness::compaction::context_used_percent(used, max),
        }
    }
}

/// 文本块拼接视图（结果文本口径：Text 块按序换行拼接）。
fn blocks_text<'a, T, F>(content: &'a [T], text_of: F) -> String
where
    F: Fn(&'a T) -> Option<&'a String>,
{
    content
        .iter()
        .filter_map(|b| text_of(b).map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn user_text(content: &[InputContentBlock]) -> String {
    blocks_text(content, |b| match b {
        InputContentBlock::Text { text } => Some(text),
        _ => None,
    })
}

fn assistant_text(content: &[ContentBlock]) -> String {
    blocks_text(content, |b| match b {
        ContentBlock::Text { text } => Some(text),
        _ => None,
    })
}

#[cfg(test)]
#[path = "sink_tests.rs"]
mod tests;
