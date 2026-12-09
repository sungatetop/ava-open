//! 交互工具（M10c-2，设计 §4.1 步骤 2 交互面替换）。
//!
//! 交互工具需要完全绕过 PreToolUse 钩子与审批管线、直接调用宿主端口；
//! harness 无 per-tool 分支点，本模块把六个交互分支实现为
//! [`AgentTool`] 载体，经 [`replace_in_context`] 在装配后按名替换
//! `AgentContext.tools` 中的 builtin 占位载体（definition 复用），并把
//! metadata 侧表置免审批（绕过审批 = 免审批）：
//!
//! - `AskUserQuestion`：schema 双重编码修复 + 参数校验（失败 → is_error
//!   工具结果）→ emit `QuestionRequested` → `QuestionAsker::ask` 与取消竞速；
//! - `RequestDirectory`：`DirectoryRequester::request` 与取消竞速（不 emit
//!   `DirectoryRequested` 事件，授权卡经 WsDirectoryRequester pending 表回填）；
//! - `ProposePlan`：plan 模式门禁 → plan 参数/计划文件回退 → emit
//!   `PlanProposed` → `PlanApprover::approve` 与取消竞速；批准即直落盘
//!   `plan_exit` 衔接 meta（设计 §8 M10e 补记；模式迁移由
//!   `AutoExitPlanApprover` 在 approve 内完成）；
//! - `EnterPlanMode`：无 ctx 降级 / 重复进入拒绝 / `SessionContext::enter_plan_mode`；
//! - `GetContextRemaining`：读 `context_usage` 槽（RunSink 于 assistant
//!   消息落定时写入）计算上下文余量，诚实渲染未知形态（对齐 codex）；
//! - `NewContext`：整窗切换受理（设计 §5.2）——参数校验 → 登记
//!   `pending_handoff` 槽 → 正常工具结果返回（run 不终止）；批后由
//!   `prepare_next_turn` 钩子消费提交边界，同一 run 的下一次模型请求经
//!   压缩策略 transform 落新窗（note-only 视图），任务无缝续跑。
//!
//! 免审批的一致性兜底：审批桥按 metadata 评估，交互工具登记为
//! `requires_approval=false` + risk `low`；生产装配（`start_run`）的组合
//! 闭包同时按名单短路 PreToolUse 与审批（对齐绕过语义）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ava_harness::context::AgentContext;
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ports::{
    DirectoryRequester, PlanApprover, PlanMode, PlanVerdict, QuestionAsker, SessionContext,
};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::{next_uuid, Session};
use ava_providers::{ContentBlock, ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use ava_harness::compaction::auto_compact_threshold_for_window;
use ava_harness::compaction::{Handoff, MeasureFn};

use crate::session_run::SessionEvent;

/// 交互事件下发通道：`QuestionRequested` / `PlanProposed` → pending 登记
/// （页面刷新恢复）+ 会话广播（对齐 `approval_emitter` 语义）。
pub(crate) type InteractiveNotify = Arc<dyn Fn(&SessionEvent) + Send + Sync>;

/// 交互工具共享依赖（跨 run 存活，`SessionRunHandle` 持有）。
pub(crate) struct InteractiveDeps {
    pub question_asker: Option<Arc<dyn QuestionAsker>>,
    pub directory_requester: Option<Arc<dyn DirectoryRequester>>,
    pub plan_approver: Option<Arc<dyn PlanApprover>>,
    pub session_context: Option<Arc<dyn SessionContext>>,
    /// 上下文占用测量端口（F 单一出口；闭包读压缩策略 `measure()`）。
    pub measure: MeasureFn,
    /// 上下文窗口分母兜底（装配期标称窗口，同 sink `max_window` / 压缩策略
    /// 显示口径；仅 `GetContextRemaining` 无占用基线时使用——有基线时以
    /// `measure()` 的实时分母为准，模型切换 / 自愈覆盖后不失真）。
    pub context_window: u32,
    /// 会话 transcript（`plan_exit` 衔接 meta 直落盘）。
    pub transcript: Arc<Mutex<Session>>,
    /// 模式变更记录器（EnterPlanMode 成功进入后调用：快照两轴 → mode_changed
    /// notice 落盘 + 广播；`None` = 未装配，静默跳过）。
    pub mode_change_recorder: Option<Arc<dyn Fn() + Send + Sync>>,
    /// 整窗切换受理槽（NewContext 校验成功后登记；批后 `prepare_next_turn`
    /// 钩子消费提交。take-once，跨 run 存活）。
    pub pending_handoff: Arc<Mutex<Option<Handoff>>>,
}

/// 交互分支枚举（单一载体按 kind 分发，避免多个近似结构体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InteractiveKind {
    Question,
    Directory,
    Plan,
    EnterPlan,
    ContextRemaining,
    NewContext,
}

impl InteractiveKind {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "AskUserQuestion" => Some(Self::Question),
            "RequestDirectory" => Some(Self::Directory),
            "ProposePlan" => Some(Self::Plan),
            "EnterPlanMode" => Some(Self::EnterPlan),
            "GetContextRemaining" => Some(Self::ContextRemaining),
            "NewContext" => Some(Self::NewContext),
            _ => None,
        }
    }
}

/// 交互工具载体（每 run 装配期构造，替换 builtin 占位）。
pub(crate) struct InteractiveTool {
    def: ToolDefinition,
    kind: InteractiveKind,
    deps: Arc<InteractiveDeps>,
    notify: Option<InteractiveNotify>,
}

impl AgentTool for InteractiveTool {
    fn definition(&self) -> ToolDefinition {
        self.def.clone()
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let this = self;
        let cancel = cancel.clone();
        let call = call.clone();
        Box::pin(async move {
            let value = this
                .run(&call, &cancel)
                .await
                .map_err(ToolFailure::message)?;
            Ok(AgentToolResult {
                content: vec![ContentBlock::Text {
                    text: value.to_string(),
                }],
                details: value,
                // 交互工具均不终局 run：NewContext 受理后同一 run 经
                // prepare_next_turn 提交边界无缝续跑（见模块文档）。
                terminate: false,
                added_tool_names: Vec::new(),
            })
        })
    }
}

impl InteractiveTool {
    /// 分支分发（返回值约定：`Ok(json)` 正常结果 / `Err(text)` is_error 工具结果）。
    async fn run(&self, call: &ToolCall, cancel: &CancellationToken) -> Result<Value, String> {
        match self.kind {
            InteractiveKind::Question => self.ask_user_question(call, cancel).await,
            InteractiveKind::Directory => self.request_directory(&call.arguments, cancel).await,
            InteractiveKind::Plan => self.propose_plan(&call.arguments, cancel).await,
            InteractiveKind::EnterPlan => Ok(self.enter_plan_mode()),
            InteractiveKind::ContextRemaining => Ok(self.context_remaining()),
            InteractiveKind::NewContext => self.new_context(&call.arguments),
        }
    }

    /// AskUserQuestion：schema 修复后进提问卡。
    async fn ask_user_question(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        // LLM 可能把 schema 双重编码为 JSON 字符串：先尝试解析还原为对象；
        // 解析失败保留原值，交给校验统一报错（宽松修复策略）。
        let mut arguments = call.arguments.clone();
        if let Some(Value::String(s)) = arguments.get("schema").cloned() {
            if let Ok(parsed) = serde_json::from_str::<Value>(&s) {
                arguments["schema"] = parsed;
            }
        }
        // 校验失败以 is_error 工具结果反馈 LLM（下一轮重新生成 schema），
        // 而不是带着脏 schema 弹提问卡阻塞等待。
        let (message, schema) = match ava_toolkit::validate_ask_user_question_args(&arguments) {
            Ok(pair) => pair,
            Err(formatted) => return Err(formatted),
        };
        if let Some(notify) = &self.notify {
            notify(&SessionEvent::QuestionRequested {
                message: message.clone(),
                schema: schema.clone(),
                tool_call_id: call.id.clone(),
            });
        }
        let Some(asker) = &self.deps.question_asker else {
            return Ok(serde_json::json!({
                "answer": "",
                "error": "asking isn't available in this surface",
            }));
        };
        let answer = tokio::select! {
            _ = cancel.cancelled() => return Err("已被用户中断".to_string()),
            answer = asker.ask(&message, &schema, &call.id) => answer,
        };
        Ok(question_result(&message, &answer))
    }

    /// RequestDirectory：目录授权卡。
    async fn request_directory(
        &self,
        arguments: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let reason = arguments
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or("");
        let writable = arguments
            .get("writable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let Some(requester) = &self.deps.directory_requester else {
            return Ok(serde_json::json!({
                "granted": false,
                "error": "directory requests aren't available in this surface",
            }));
        };
        // 不 emit DirectoryRequested 事件（授权卡经 WsDirectoryRequester
        // pending 表回填），对齐现状不发射。
        let granted = tokio::select! {
            _ = cancel.cancelled() => return Err("已被用户中断".to_string()),
            granted = requester.request(reason, path, writable) => granted,
        };
        Ok(serde_json::json!({ "granted": granted }))
    }

    /// ProposePlan：计划提交与审批。
    async fn propose_plan(
        &self,
        arguments: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        // 模式门禁：非 plan 模式直接返回错误，不 emit、不进入审批等待。
        let ctx = self.deps.session_context.clone();
        if let Some(ctx) = &ctx {
            if !ctx.is_plan_mode() {
                return Ok(serde_json::json!({
                    "approved": false,
                    "error": "ProposePlan is only available in plan mode",
                }));
            }
        }
        let mut plan = arguments
            .get("plan")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // plan 参数留空时回退读取当前会话计划文件内容；仍空 → 错误。
        if plan.trim().is_empty() {
            match ctx.as_deref().and_then(SessionContext::plan_file_content) {
                Some(content) if !content.trim().is_empty() => plan = content,
                _ => {
                    return Ok(serde_json::json!({
                        "approved": false,
                        "error": "plan is empty — write the plan file first, or pass the plan argument",
                    }));
                }
            }
        }
        let plan_file = ctx.as_deref().and_then(SessionContext::plan_file_path);
        if let Some(notify) = &self.notify {
            notify(&SessionEvent::PlanProposed { plan: plan.clone() });
        }
        let Some(approver) = &self.deps.plan_approver else {
            return Ok(serde_json::json!({
                "approved": false,
                "error": "plan approval isn't available in this surface",
            }));
        };
        let decision = tokio::select! {
            _ = cancel.cancelled() => return Err("已被用户中断".to_string()),
            decision = approver.approve(&plan) => decision,
        };
        // 三分支裁决（对齐 onion PlanVerdict / dsh exit_plan_mode）：
        // - Approve：批准退出 plan 模式，工具成功，模型按计划实施；
        // - KeepPlanning：拒绝（可附意见）→ 工具失败，模型按反馈修订重提；
        // - Dismissed：用户关闭评审 / 无响应 → 工具失败，模型保持 plan
        //   模式等待下一条用户消息（不强迫无反馈修订）。
        match decision.verdict {
            PlanVerdict::Approve => {
                // 批准后按所选执行模式切换（AutoExitPlanApprover 在 approve 内完成
                // 模式迁移）；auto 模式后续写操作不再逐次审批。
                let mode = decision
                    .mode
                    .unwrap_or(PlanMode::Interactive)
                    .as_str()
                    .to_string();
                let note = match &plan_file {
                    Some(p) => format!(
                        "plan approved — implement it now. Your plan has been saved to: {p}; refer back to it if needed during implementation."
                    ),
                    None => "plan approved — implement it now".to_string(),
                };
                // 退出衔接：批准即退出 plan 模式，向下一轮 run 首注入一次性衔接
                // 上下文（is_meta user 消息直落盘，跨 run 读桥恢复等价可见）。
                let mut exit_meta = format!(
                    "plan mode exited — your plan was approved ({mode}) and you are now implementing it."
                );
                if let Some(p) = &plan_file {
                    exit_meta.push_str(&format!(
                        " The approved plan is saved at {p}; re-read it whenever you need the full plan (e.g. after context compaction)."
                    ));
                }
                {
                    let mut session = self.lock_transcript();
                    let _ = session.append_user_meta(&next_uuid(), &exit_meta);
                }
                Ok(serde_json::json!({
                    "approved": true,
                    "mode": mode,
                    "plan_file": plan_file,
                    "note": note,
                }))
            }
            PlanVerdict::KeepPlanning => {
                let mut msg = "plan not approved; keep planning".to_string();
                if let Some(fb) = &decision.feedback {
                    if !fb.trim().is_empty() {
                        msg = format!("plan not approved; keep planning — user feedback: {fb}");
                    }
                }
                Err(msg)
            }
            PlanVerdict::Dismissed => Err(
                "plan review dismissed; stay in plan mode and wait for the user's next message"
                    .to_string(),
            ),
        }
    }

    /// EnterPlanMode：进入计划模式。
    fn enter_plan_mode(&self) -> Value {
        match &self.deps.session_context {
            // 子代理 / 无会话上下文表面：优雅降级。
            None => serde_json::json!({
                "entered": false,
                "error": "plan mode entry isn't available in this surface",
            }),
            // 已在 plan 模式：拒绝重复进入。
            Some(ctx) if ctx.is_plan_mode() => serde_json::json!({
                "entered": false,
                "error": "already in plan mode — follow the plan-mode workflow and call ProposePlan when ready",
            }),
            Some(ctx) => {
                ctx.enter_plan_mode();
                // 成对记录模式变更（前端 chip 同步 + 重启水合事实源）。
                if let Some(record) = &self.deps.mode_change_recorder {
                    record();
                }
                serde_json::json!({
                    "entered": true,
                    "note": "Plan mode is now active. Explore with read-only tools only, design the approach, write your plan into the plan file, then call ProposePlan with the plan argument left empty to submit it for approval.",
                })
            }
        }
    }

    /// GetContextRemaining：上下文余量自报。
    ///
    /// 测量端口返回 `None`（新会话首轮前无账本）时余量未知：后缀估算缺
    /// 系统提示/历史基线，报出去会严重高估余量（诚实渲染）。
    fn context_remaining(&self) -> Value {
        match (self.deps.measure)() {
            None => serde_json::json!({
                "tokens_used": null,
                "context_window": self.deps.context_window,
                "tokens_left": null,
                "auto_compact_threshold": null,
                "used_percent": null,
                "detail": "context usage is unknown until the first model response arrives",
            }),
            // 有占用基线：分母/百分比取 `measure()` 实时值（模型切换 / 自愈
            // 覆盖后跟随，对齐 cc 每次渲染实时解析窗口），不再用装配期静态值。
            Some(usage) => {
                let window = usage.max_tokens;
                serde_json::json!({
                    "tokens_used": usage.used_tokens,
                    "context_window": window,
                    "tokens_left": window.saturating_sub(usage.used_tokens),
                    "auto_compact_threshold": auto_compact_threshold_for_window(window),
                    "used_percent": usage.used_percent,
                })
            }
        }
    }

    /// NewContext：整窗切换受理（设计 §5.2）。
    ///
    /// 参数卫生校验（summary 非空 ≤8000 字符、files ≤9 去重保序）通过即登记
    /// `pending_handoff` 槽并返回正常工具结果（run 不终止）；校验失败以
    /// is_error 结果反馈——不落地任何状态，模型可修正重试。提交发生在批后
    /// `prepare_next_turn` 钩子（session_run 消费 pending → commit）：同一
    /// run 的下一次模型请求即落新窗（note-only 视图），任务无缝续跑。
    fn new_context(&self, arguments: &Value) -> Result<Value, String> {
        let (note, files) = ava_toolkit::validate_new_context_args(arguments)?;
        *self.lock_pending_handoff() = Some(Handoff {
            note,
            files: files.clone(),
        });
        Ok(serde_json::json!({
            "switched": true,
            "note": "Context switch committed. The next model request starts from \
                     your handoff note and the workspace state on disk - continue \
                     the task from the note's Next section.",
            "files": files,
        }))
    }

    fn lock_pending_handoff(&self) -> MutexGuard<'_, Option<Handoff>> {
        self.deps
            .pending_handoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_transcript(&self) -> MutexGuard<'_, Session> {
        self.deps
            .transcript
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// 提问结果 JSON：正文随结果落盘（R#7），前端 live 与历史重载共用解析。
fn question_result(message: &str, answer: &str) -> Value {
    let parsed = serde_json::from_str::<Value>(answer).ok();
    let cancelled = parsed
        .as_ref()
        .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
        .unwrap_or(false);
    let answer_value = parsed.unwrap_or_else(|| Value::String(answer.to_string()));
    serde_json::json!({
        "question": message,
        "answer": answer_value,
        "cancelled": cancelled,
    })
}

/// 交互工具名单（组合闭包短路 PreToolUse 与审批的判定基准）。
pub(crate) const INTERACTIVE_TOOL_NAMES: [&str; 6] = [
    "AskUserQuestion",
    "RequestDirectory",
    "ProposePlan",
    "EnterPlanMode",
    "GetContextRemaining",
    "NewContext",
];

/// 按名替换装配产物中的交互工具（definition 复用 builtin 占位载体）并把
/// metadata 侧表置免审批。`deps` 为 `None` 时不替换（builtin 载体保持降级
/// 行为，与 M10b 现状一致）。
pub(crate) fn replace_in_context(
    context: &mut AgentContext,
    deps: Option<&Arc<InteractiveDeps>>,
    notify: Option<InteractiveNotify>,
    metadata: &mut HashMap<String, ToolMetadata>,
) {
    let Some(deps) = deps else {
        return;
    };
    for name in INTERACTIVE_TOOL_NAMES {
        let Some(pos) = context
            .tools
            .iter()
            .position(|t| t.definition().name == name)
        else {
            continue;
        };
        let Some(kind) = InteractiveKind::from_name(name) else {
            continue;
        };
        let def = context.tools[pos].definition();
        context.tools[pos] = Arc::new(InteractiveTool {
            def,
            kind,
            deps: Arc::clone(deps),
            notify: notify.clone(),
        });
        // 引擎交互分支完全绕过审批管线；登记免审批使审批桥评估结果一致
        // （风险 low + requires_approval false → 判定层放行）。
        metadata.insert(
            name.to_string(),
            ToolMetadata {
                risk_level: "low".to_string(),
                requires_approval: false,
                category: "interactive".to_string(),
            },
        );
    }
}

#[cfg(test)]
#[path = "interactive_tests.rs"]
mod tests;
