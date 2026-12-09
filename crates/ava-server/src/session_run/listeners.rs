//! session run listener 装配（设计 `docs/ava-harness/design/harness-listener-migration-design.md`
//! §7 阶段3）：把 `start_run` 组合闭包拆为独立 listener impl，可插拔注册。
//!
//! 双轨约定（设计 §8.1）：`LoopHooks` 保留为瀑布终端。本模块 listener 承载的
//! 闭包不再写入 `config.hooks`；无法无损映射的闭包继续走 hooks：
//! - `transform_context`（请求视图语义：输入全史、输出请求视图不落盘，与
//!   `pre_step` 的「改写落盘批次」不可调和）；
//! - `prepare_turn`（轮输入供给：`turn_stopping` 无注入/决策面）；
//! - `prepare_next_turn`（整窗切换：`turn_stopping` 无全史快照输入）。
//!
//! 注册序（§7 决策 ③，`listeners[0]` 最外层）：
//! `[ReminderBus] → [SlotProjector] → [CompactionRequest] → [Approval] → [HookRunner]`
//!
//! 语义差异备忘（onion 语义取舍）：`tool` 瀑布的 listener 先于终端 preflight
//! （工具存在性/取消检查）执行——不存在工具的调用现在也会触发 PreToolUse 钩子
//! 与权限评估；拒绝字符串精确保持既有值，审批卡对不存在工具名通常不命中
//! 权限规则（不 `needs_user`），实际影响可忽略。

use std::sync::{Arc, Mutex, PoisonError};

use ava_harness::compaction::CompactionStrategy;
use ava_harness::hooks::RequestPreparation;
use ava_harness::listener::{
    ClaimedInput, Listener, ListenerCtx, PreStepDecision, StepRoute, ToolAdmission,
};
use ava_harness::message::ToolResultMessage;
use ava_harness::transcript::{next_uuid, Session};
use ava_harness::waterfall::{BoxFuture, Next};
use ava_providers::ToolCall;

use super::hooks::HookWiring;
use crate::assembly::interactive::INTERACTIVE_TOOL_NAMES;
use crate::bridges::approval::ApprovalBridge;

/// 提醒总线 listener（`pre_step`）：digest 去重 + 预算截断的提醒注入。
///
/// 承载原 `prepare_step` 组合闭包的 bus 半区。注册在最外层（先于 SlotProjector），
/// 瀑布序保持既有公告序 `[bus 提醒, slots 投影, claimed 批次]`。
pub(crate) struct ReminderBusListener {
    bus: Arc<ava_harness::ReminderBus>,
}

impl ReminderBusListener {
    pub(crate) fn new(bus: Arc<ava_harness::ReminderBus>) -> Self {
        Self { bus }
    }
}

impl Listener for ReminderBusListener {
    fn pre_step(
        &self,
        _ctx: ListenerCtx,
        input: ClaimedInput,
        next: Next<ClaimedInput, PreStepDecision>,
    ) -> BoxFuture<PreStepDecision> {
        let bus = Arc::clone(&self.bus);
        Box::pin(async move {
            let decision = next(input).await;
            // 透传 = 观测；仅对 Enter 前置本层注入（Reject 原样上抛）。
            match decision {
                PreStepDecision::Enter { mut messages } => {
                    let mut combined = bus.drain().await;
                    combined.append(&mut messages);
                    PreStepDecision::Enter { messages: combined }
                }
                decision => decision,
            }
        })
    }
}

/// 快照 slot 投影 listener（`pre_step`）：易失投影宿主供给（slot replace 语义，
/// `input.next_seq` 为登记基准）。
///
/// 承载原 `prepare_step` 组合闭包的 slots 半区。零投影（`None`）时纯透传。
pub(crate) struct SlotProjectorListener {
    slots: Option<Arc<ava_harness::SlotProjector>>,
}

impl SlotProjectorListener {
    pub(crate) fn new(slots: Option<Arc<ava_harness::SlotProjector>>) -> Self {
        Self { slots }
    }
}

impl Listener for SlotProjectorListener {
    fn pre_step(
        &self,
        _ctx: ListenerCtx,
        input: ClaimedInput,
        next: Next<ClaimedInput, PreStepDecision>,
    ) -> BoxFuture<PreStepDecision> {
        let slots = self.slots.clone();
        // next_seq 在同步段取定（Copy；BoxFuture 隐含 'static，不借用 input）。
        let next_seq = input.next_seq;
        Box::pin(async move {
            let decision = next(input).await;
            match (slots, decision) {
                (Some(projector), PreStepDecision::Enter { mut messages }) => {
                    let mut combined = projector.drain(next_seq).await;
                    combined.append(&mut messages);
                    PreStepDecision::Enter { messages: combined }
                }
                (_, decision) => decision,
            }
        })
    }
}

/// 审批 listener（`tool` 准入瀑布）：交互名单短路 → PreToolUse 决策消费
/// （terminate / block / forced_ask）→ 审批管线。
///
/// 承载原 `before_tool_call` 组合闭包。决策映射：
/// - 放行（原 `None`）→ `next(call)` 透传终端 preflight（工具存在性/取消检查）；
/// - 阻断（原 `Some(block)`）→ [`ToolAdmission::Deny`]（reason 默认文案对齐
///   终端既有转换，e2e 依赖）。
pub(crate) struct ApprovalListener {
    wiring: Arc<HookWiring>,
    approval: Arc<ApprovalBridge>,
}

impl ApprovalListener {
    pub(crate) fn new(wiring: Arc<HookWiring>, approval: Arc<ApprovalBridge>) -> Self {
        Self { wiring, approval }
    }
}

impl Listener for ApprovalListener {
    fn tool(
        &self,
        _ctx: ListenerCtx,
        call: ToolCall,
        next: Next<ToolCall, ToolAdmission>,
    ) -> BoxFuture<ToolAdmission> {
        let wiring = Arc::clone(&self.wiring);
        let approval = Arc::clone(&self.approval);
        Box::pin(async move {
            // 交互名单短路：交互分支完全绕过钩子与审批。
            if INTERACTIVE_TOOL_NAMES.contains(&call.name.as_str()) {
                return next(call).await;
            }
            let pre = wiring.pre_tool_use(&call).await;
            if pre.terminate {
                let reason = match pre.terminate_reason {
                    Some(r) if !r.is_empty() => {
                        format!("Turn stopped by PreToolUse hook: {r}")
                    }
                    _ => "Turn stopped by PreToolUse hook (continuation prevented).".to_string(),
                };
                return ToolAdmission::Deny {
                    call,
                    reason,
                    terminate: true,
                };
            }
            if pre.block {
                return ToolAdmission::Deny {
                    call,
                    reason: pre
                        .block_reason
                        .unwrap_or_else(|| "Tool execution was blocked".into()),
                    terminate: false,
                };
            }
            let blocked = if pre.forced_ask {
                approval
                    .handle_forced(call.clone(), pre.forced_reason)
                    .await
            } else {
                approval.handle(call.clone()).await
            };
            match blocked {
                Some(result) => ToolAdmission::Deny {
                    call,
                    reason: result
                        .reason
                        .unwrap_or_else(|| "Tool execution was blocked".into()),
                    terminate: result.terminate,
                },
                // 放行：交终端 preflight（存在性/取消检查 + 后续 listener）。
                None => next(call).await,
            }
        })
    }
}

/// 钩子 runner listener（`tool_post`）：PostToolUse / PostToolUseFailure 反馈
/// 与上下文注入（contexts 推入 pending，请求前经 transform_context drain 落盘）。
///
/// 承载原 `after_tool_call` 组合闭包。时机变化（设计 §5.1 映射）：原钩子在工具
/// 执行完成即刻触发，现统一在批次 Phase 3 按模型序回调——pending 产出仍全部
/// 在下一次请求前 drain，注入语义不变。
pub(crate) struct HookRunnerListener {
    wiring: Arc<HookWiring>,
}

impl HookRunnerListener {
    pub(crate) fn new(wiring: Arc<HookWiring>) -> Self {
        Self { wiring }
    }
}

impl Listener for HookRunnerListener {
    fn tool_post(
        &self,
        _ctx: ListenerCtx,
        call: &ToolCall,
        result: &ToolResultMessage,
    ) -> BoxFuture<()> {
        let wiring = Arc::clone(&self.wiring);
        let call = call.clone();
        let result = result.clone();
        Box::pin(async move {
            wiring
                .post_tool_use(&call, &result.content, &result.details, result.is_error)
                .await;
        })
    }
}

/// 压缩请求 listener（`request` 瀑布）：每请求刷新压缩影子请求前缀（system +
/// 当前工具面——含中途引入的工具）；B 窗口契约登记挂点：provider/model/解析
/// 窗口/来源任一变化即落盘 `request_context` notice（去重；Default 来源仅
/// tracing 留痕，不下发前端）。不覆写模型。
///
/// 承载原 `prepare_request` 组合闭包（H3 请求边界收拢，对齐 dsh prepareRequest）。
pub(crate) struct CompactionRequestListener {
    compaction: Arc<CompactionStrategy>,
    transcript: Arc<Mutex<Session>>,
    provider_name: String,
}

impl CompactionRequestListener {
    pub(crate) fn new(
        compaction: Arc<CompactionStrategy>,
        transcript: Arc<Mutex<Session>>,
        provider_name: String,
    ) -> Self {
        Self {
            compaction,
            transcript,
            provider_name,
        }
    }
}

impl Listener for CompactionRequestListener {
    fn request(
        &self,
        _ctx: ListenerCtx,
        draft: RequestPreparation,
        next: Next<RequestPreparation, StepRoute>,
    ) -> BoxFuture<StepRoute> {
        let compaction = Arc::clone(&self.compaction);
        let transcript = Arc::clone(&self.transcript);
        let provider_name = self.provider_name.clone();
        Box::pin(async move {
            // 先透传（终端无 prepare_request 钩子，直通），再对本请求最终草稿
            // 做登记副作用——尊重下游 listener 改写。
            let route = next(draft).await;
            let preparation = &route.draft;
            compaction.set_request_context(
                preparation.system_prompt.clone(),
                preparation.tool_definitions.clone(),
            );
            if let Some(reg) = compaction.register_window(&provider_name, &preparation.model) {
                // 契约记录：log-only notice（历史重建跳过；读侧反扫恢复）。
                // Default 来源仅 tracing 留痕（宿主装配/子代理侧 warn），不下发前端。
                let record = reg.context;
                let uuid = next_uuid();
                let _ = transcript
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .append_request_context(
                        &uuid,
                        &record.provider,
                        &record.model,
                        record.context_window,
                        record.source.as_str(),
                    );
            }
            route
        })
    }
}
