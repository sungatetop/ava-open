//! 会话钩子接线（M10c-2，设计 §4.1 步骤 2 hooks 链）。
//!
//! 把 [`ava_harness::hooks::HookRunner`]（settings/插件/技能/智能体 frontmatter 多来源
//! 聚合，由 `sessions/registry.rs::build_hook_runner` 构造）组装为 harness
//! `LoopHooks` 各钩子闭包：
//!
//! - **PreToolUse**：`prevent_continuation` →
//!   终止整批（AtomicBool 置位，批次内剩余调用短路 block+terminate）；
//!   `blocked()` → block（reason
//!   = blocking_errors 拼接）；`Allow` → 走正常审批管线；`Ask` → ForcedAsk
//!   强制审批（`ApprovalBridge::handle_forced`）；`updated_input` 有意豁免
//!   （设计 §8 M10e 补记）。
//! - **PostToolUse / PostToolUseFailure**：反馈
//!   （`Tool hook feedback: {error}`）与 additionalContexts 推入 pending 队列
//!   （**不落盘**），请求前经 [`HookWiring::compose_transform`] drain 落盘
//!   `append_user_meta` 并注入视图——落盘时机在请求前（设计 §8 M10e 补记）。
//! - **UserPromptSubmit**：blocking → Err（调用方发
//!   `user_prompt_hook_blocked` 错误并拒绝 run）；contexts → 与主输入同批
//!   注入（并入 `RunInput.meta_contexts`）；payload 仅 `{prompt}`，matcher
//!   = None；发 `HookExecuted`。
//! - **SessionStart**：blocking 忽略；contexts
//!   → meta 上下文；`initial_user_message` 返回调用方作下轮预填；**不发**
//!   `HookExecuted`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use ava_harness::hooks::TransformContext;
use ava_harness::hooks::{AggregatedHookResult, HookEvent, Outcome, PermissionDecision};
use ava_harness::message::AgentMessage;
use ava_harness::transcript::{next_uuid, Session};
use ava_providers::ToolCall;

use super::event::SessionEvent;
use super::sink::SessionEventEmitter;

/// PreToolUse 聚合决策（消费方 = start_run 的 `before_tool_call` 组合闭包）。
#[derive(Debug, Default)]
pub(crate) struct PreToolHook {
    /// 终止整批（prevent_continuation）。
    pub terminate: bool,
    /// 终止原因（stopReason；None/空 → 默认文案）。
    pub terminate_reason: Option<String>,
    /// 阻止本调用执行（deny / exit 2 阻断）。
    pub block: bool,
    pub block_reason: Option<String>,
    /// 强制用户审批（ask）：跳过放行旁路与常驻授权。
    pub forced_ask: bool,
    /// 强制审批理由（permissionDecisionReason）。
    pub forced_reason: Option<String>,
}

/// SessionStart 钩子产物。
/// 字段消费方 = M10c-3 sessions 主链路接线。
#[allow(dead_code)]
#[derive(Debug, Default)]
pub(crate) struct SessionStartHooksOutcome {
    /// meta 注入段（session_start 钩子产出；调用方并入 `RunInput.meta_contexts`）。
    pub meta_contexts: Vec<String>,
    /// 下轮预填输入（单次消费）。
    pub initial_user_message: Option<String>,
}

/// 会话钩子接线（每 run 一实例，`start_run` 构造；跨 run 状态仅 transcript）。
pub(crate) struct HookWiring {
    runner: Option<Arc<ava_harness::hooks::HookRunner>>,
    /// 会话 transcript（钩子 contexts 落盘 `append_user_meta`，跨 run 读桥恢复）。
    transcript: Arc<Mutex<Session>>,
    /// PostToolUse 反馈 pending（请求前 drain 即清空）。
    pending: Mutex<Vec<String>>,
    /// 本 run 已注入的 contexts（每次请求 append 全部，维持 run 内可见性）。
    injected: Mutex<Vec<String>>,
    /// PreToolUse prevent_continuation 已触发（批次内剩余调用短路）。
    terminated: AtomicBool,
    emit: SessionEventEmitter,
}

impl HookWiring {
    pub(crate) fn new(
        runner: Option<Arc<ava_harness::hooks::HookRunner>>,
        transcript: Arc<Mutex<Session>>,
        emit: SessionEventEmitter,
    ) -> Arc<Self> {
        Arc::new(Self {
            runner,
            transcript,
            pending: Mutex::new(Vec::new()),
            injected: Mutex::new(Vec::new()),
            terminated: AtomicBool::new(false),
            emit,
        })
    }

    /// 会话级复用 + 每次 run 重置易失状态（路径 A 常驻 driver）：runner/
    /// transcript/emit 均为会话级资源（跨 run 存活）；pending/injected/terminated
    /// 为 per-run 易失字段，`start_run` 装配前调用本方法重置，使同一 `HookWiring`
    /// 实例可跨 run 复用（hook 闭包捕获 `Arc<Self>`，无需每次 run 重建）。
    pub(crate) fn reset_run(&self) {
        *self.lock_pending() = Vec::new();
        *self.lock_injected() = Vec::new();
        self.terminated.store(false, Ordering::SeqCst);
    }

    /// PreToolUse 钩子（matcher = 工具名；payload = `{tool_name, tool_input}`）。
    pub(crate) async fn pre_tool_use(&self, call: &ToolCall) -> PreToolHook {
        // 批次终止后剩余调用直接短路（本调用与未处理调用补配对
        // error tool_result；harness 侧由 block+terminate 走同批收束）。
        if self.terminated.load(Ordering::SeqCst) {
            return PreToolHook {
                terminate: true,
                ..PreToolHook::default()
            };
        }
        let Some(runner) = &self.runner else {
            return PreToolHook::default();
        };
        let started = Instant::now();
        let aggregated = runner
            .run(
                HookEvent::PreToolUse,
                Some(&call.name),
                ava_harness::hooks::hook_input(&call.name, &call.arguments),
            )
            .await;
        self.emit_hook_executed(
            HookEvent::PreToolUse,
            Some(&call.name),
            &aggregated,
            started,
        );
        if aggregated.prevent_continuation {
            self.terminated.store(true, Ordering::SeqCst);
            return PreToolHook {
                terminate: true,
                terminate_reason: aggregated.stop_reason,
                ..PreToolHook::default()
            };
        }
        if aggregated.blocked() {
            return PreToolHook {
                block: true,
                block_reason: Some(aggregated.blocking_errors.join("; ")),
                ..PreToolHook::default()
            };
        }
        match aggregated.permission {
            Some(PermissionDecision::Ask) => PreToolHook {
                forced_ask: true,
                forced_reason: aggregated.permission_decision_reason,
                ..PreToolHook::default()
            },
            // Allow / None → 正常审批管线（Deny 已并入 blocked）。
            _ => PreToolHook::default(),
        }
    }

    /// PostToolUse / PostToolUseFailure 钩子（harness `after_tool_call` 桥）。
    ///
    /// 成功 → PostToolUse（payload `tool_response` = details JSON）；失败 →
    /// PostToolUseFailure（payload `error` = 结果文本）。反馈与 contexts 推入
    /// pending 队列；不覆写工具结果（阻断仅反馈模型，不回滚已执行结果）。
    ///
    /// 消费方为 `HookRunnerListener::tool_post`（阶段3 listener 装配，入参
    /// `ToolResultMessage`，字段面 content/details/is_error）。
    pub(crate) async fn post_tool_use(
        &self,
        call: &ToolCall,
        content: &[ava_providers::ContentBlock],
        details: &serde_json::Value,
        is_error: bool,
    ) {
        let Some(runner) = &self.runner else {
            return;
        };
        let started = Instant::now();
        let event = if is_error {
            HookEvent::PostToolUseFailure
        } else {
            HookEvent::PostToolUse
        };
        let payload = if is_error {
            ava_harness::hooks::post_tool_use_failure_input(
                &call.name,
                &call.arguments,
                &assistant_text(content),
            )
        } else {
            ava_harness::hooks::post_tool_use_input(&call.name, &call.arguments, details)
        };
        let aggregated = runner.run(event, Some(&call.name), payload).await;
        self.emit_hook_executed(event, Some(&call.name), &aggregated, started);
        let mut pending = self.lock_pending();
        pending.extend(aggregated.additional_contexts.iter().cloned());
        for error in &aggregated.blocking_errors {
            pending.push(format!("Tool hook feedback: {error}"));
        }
    }

    /// UserPromptSubmit 钩子（payload 仅 `{prompt}`；matcher = None）。
    ///
    /// `Err(join("\n"))` = blocking 出口（调用方拒绝 run 并发
    /// `user_prompt_hook_blocked` 错误，不落盘主输入）；`Ok(contexts)` 并入
    /// `RunInput.meta_contexts`（与主输入同批落盘，turn 首进入模型上下文）。
    pub(crate) async fn user_prompt_submit(&self, prompt: &str) -> Result<Vec<String>, String> {
        let Some(runner) = &self.runner else {
            return Ok(Vec::new());
        };
        let started = Instant::now();
        let aggregated = runner
            .run(
                HookEvent::UserPromptSubmit,
                None,
                serde_json::json!({ "prompt": prompt }),
            )
            .await;
        self.emit_hook_executed(HookEvent::UserPromptSubmit, None, &aggregated, started);
        if !aggregated.blocking_errors.is_empty() {
            return Err(aggregated.blocking_errors.join("\n"));
        }
        Ok(aggregated.additional_contexts)
    }

    /// SessionStart 钩子（matcher = source；payload `{source, model, agent_type?}`）。
    ///
    /// blocking 忽略（对齐 sessionStart.ts「ignoring blocking errors」）；**不发**
    /// `HookExecuted`；watchPaths 忽略（无文件监视器）。
    pub(crate) async fn session_start(
        &self,
        source: &str,
        model: &str,
        agent_type: Option<&str>,
    ) -> SessionStartHooksOutcome {
        let Some(runner) = &self.runner else {
            return SessionStartHooksOutcome::default();
        };
        let mut payload = serde_json::json!({ "source": source, "model": model });
        if let Some(agent) = agent_type {
            payload["agent_type"] = serde_json::Value::String(agent.to_string());
        }
        let aggregated = runner
            .run(HookEvent::SessionStart, Some(source), payload)
            .await;
        SessionStartHooksOutcome {
            meta_contexts: aggregated.additional_contexts,
            initial_user_message: aggregated.initial_user_message,
        }
    }

    /// 串联压缩变换与钩子 contexts 注入（harness `transform_context`）。
    ///
    /// 执行序：`inner`（压缩策略）先 → drain pending 逐条落盘
    /// `append_user_meta` 并移入 injected → append injected 全部为 user 消息。
    /// run 内每请求恰好一份（pending drain 即清空、injected 随请求重放）；
    /// 跨 run 由 transcript 读桥恢复。注入位置随请求漂移为有意偏差（设计 §8）。
    pub(crate) fn compose_transform(
        self: &Arc<Self>,
        inner: Option<TransformContext>,
    ) -> TransformContext {
        let wiring = Arc::clone(self);
        Arc::new(move |messages| {
            let wiring = Arc::clone(&wiring);
            let inner = inner.clone();
            Box::pin(async move {
                let mut messages = match inner {
                    Some(inner) => inner(messages).await,
                    None => messages,
                };
                wiring.drain_pending();
                for text in wiring.lock_injected().iter() {
                    messages.push(AgentMessage::user_text(text.clone()));
                }
                messages
            })
        })
    }

    /// drain pending：逐条落盘 `append_user_meta`（uuid 就地生成）并移入
    /// injected（落盘 + 进上下文两步）。
    fn drain_pending(&self) {
        let drained = std::mem::take(&mut *self.lock_pending());
        if drained.is_empty() {
            return;
        }
        {
            let mut session = self.lock_transcript();
            for text in &drained {
                let _ = session.append_user_meta(&next_uuid(), text);
            }
        }
        self.lock_injected().extend(drained);
    }

    /// 广播 `HookExecuted`（零命中不发射）。
    fn emit_hook_executed(
        &self,
        event: HookEvent,
        matcher: Option<&str>,
        aggregated: &AggregatedHookResult,
        started: Instant,
    ) {
        if aggregated.outputs.is_empty() {
            return;
        }
        let ev = SessionEvent::HookExecuted {
            hook_event: event.as_str().to_string(),
            matcher: matcher.map(str::to_string),
            hook_count: aggregated.outputs.len() as u32,
            blocked: aggregated.blocked(),
            permission: aggregated.permission.map(|p| {
                match p {
                    PermissionDecision::Allow => "allow",
                    PermissionDecision::Deny => "deny",
                    PermissionDecision::Ask => "ask",
                }
                .to_string()
            }),
            error_count: aggregated
                .outputs
                .iter()
                .filter(|o| o.outcome == Some(Outcome::NonBlockingError))
                .count() as u32,
            context_count: aggregated.additional_contexts.len() as u32,
            duration_ms: started.elapsed().as_millis() as u64,
        };
        (self.emit)(&ev);
    }

    fn lock_pending(&self) -> MutexGuard<'_, Vec<String>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_injected(&self) -> MutexGuard<'_, Vec<String>> {
        self.injected.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_transcript(&self) -> MutexGuard<'_, Session> {
        self.transcript
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// 内容块文本拼接（多块 `\n` 连接；对齐 sink `assistant_text` 语义）。
fn assistant_text(content: &[ava_providers::ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|b| match b {
            ava_providers::ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
