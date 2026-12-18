//! `create_session` 工具（核心派发一件，设计 §5.2 / §5.2.2）：发起一个 worker
//! 会话执行任务——三段式派发的工具层闭环（provision → admit → mark_running）。

use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{butler_svc, resolve_workspace_in, text_result, truncate_title};
use crate::butler::notification::Notifier;
use crate::butler::roster::{ApprovalPolicy, RosterStore, RosterWorker};
use crate::sessions::SessionService;
use crate::utils::now_str;

pub(super) struct CreateSessionTool {
    svc: Weak<SessionService>,
    butler_session_id: String,
    notifier: Arc<Notifier>,
    /// butler 座位分区（P5）：派发会话与台账一律落该分区。
    partition: Arc<UserPartition>,
}

impl CreateSessionTool {
    pub(super) fn new(
        svc: Weak<SessionService>,
        butler_session_id: String,
        notifier: Arc<Notifier>,
        partition: Arc<UserPartition>,
    ) -> Self {
        Self {
            svc,
            butler_session_id,
            notifier,
            partition,
        }
    }
}

impl AgentTool for CreateSessionTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "create_session".to_string(),
            description: Some(
                "Start a worker session to execute a task (three phases: roster \
                          reservation → session creation → task delivery). The worker is a normal \
                          session, visible in the main UI and can be taken over by the user at any \
                          time. Returns session_id and delivery status; on creation or delivery \
                          failure the worker is marked Failed and the session_id is never reused."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "Task instruction, delivered as the first message of the worker session"
                    },
                    "workspace": {
                        "type": "string",
                        "description": "Workspace path (optional; defaults to the current active workspace, \
                                        or the default isolated area workspaces/default_workspace when no \
                                        active workspace is selected. For explicitly isolated temporary tasks, \
                                        prefer create_workspace first and pass its path)"
                    },
                    "title": {
                        "type": "string",
                        "description": "One-sentence summary of the task (used as the session title and \
                                        roster title; defaults to the beginning of task)"
                    },
                    "approval_policy": {
                        "type": "string",
                        "enum": ["auto", "escalate"],
                        "description": "Approval policy: auto=may approve on the user's behalf per safety \
                                        discipline clauses; escalate=always escalate to the user. Defaults to escalate"
                    },
                    "agent_type": {
                        "type": "string",
                        "description": "Specialist agent_type to take the task (optional, from the specialist \
                                        roster in the system prompt); defaults to the general worker when \
                                        missing or unknown"
                    },
                    "initiative": {
                        "type": "string",
                        "description": "Initiative name the task belongs to (optional, <=40 chars): when \
                                        splitting one goal into multiple subtasks, pass the same name for \
                                        workers of the same initiative so subtask progress can be looked up \
                                        by initiative. Attribution only, does not represent initiative status \
                                        (see the current goal for that). At most 5 subtasks can run per initiative"
                    }
                },
                "required": ["task"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("butler")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let call = call.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolFailure::message("create_session: cancelled"));
            }
            let svc = butler_svc(&self.svc, "create_session")?;
            let args: &Value = &call.arguments;
            let task = super::arg_str(args, "task")
                .ok_or_else(|| ToolFailure::message("create_session: 'task' is required"))?
                .trim()
                .to_string();
            if task.is_empty() {
                return Err(ToolFailure::message("create_session: task cannot be empty"));
            }
            let title = super::arg_str(args, "title")
                .map(str::to_string)
                .unwrap_or_else(|| truncate_title(&task, 30));
            let workspace =
                resolve_workspace_in(&self.partition, super::arg_str(args, "workspace"));
            let policy = match super::arg_str(args, "approval_policy") {
                Some("auto") => ApprovalPolicy::Auto,
                Some("escalate") | None => ApprovalPolicy::Escalate,
                Some(other) => {
                    return Err(ToolFailure::message(format!(
                        "create_session: unknown approval_policy {other:?} (auto|escalate)"
                    )));
                }
            };
            // 派发选型（§2.2）：agent_type 空白视同未指定。
            let agent_type = super::arg_str(args, "agent_type")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            // 立项归属（A3-1 §3.3）：空白视同未指定；超长按 40 字截断（与 title 同款
            // 宽松处理，不因命名问题拒绝一次合法派发）。
            let initiative = super::arg_str(args, "initiative")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| truncate_title(s, 40));

            // 派发数闸门（A3-2 §2.2①）：先占当日派发额度再进三段式，超限直接
            // 拒绝且不留台账记录（避免台账里出现一个没派出去的 Failed）。
            crate::butler::attention::AttentionStore::new_in(&self.partition)
                .consume_dispatch(&crate::butler::attention::today_str())
                .map_err(|reason| ToolFailure::message(format!("create_session: {reason}")))?;

            // 三段式 ①：预留（预生成 session_id，flush roster 后才准入）。
            let session_id = ava_harness::transcript::pregenerate_session_id();
            let roster = RosterStore::new_in(&self.partition);
            roster
                .provision(RosterWorker::provisioning(
                    session_id.clone(),
                    title.clone(),
                    workspace.clone(),
                    policy,
                    now_str(),
                    agent_type.clone(),
                    initiative.clone(),
                ))
                .map_err(ToolFailure::message)?;

            // 三段式 ②：准入（create 闭合；失败 → Failed(reason)）。
            let info = match svc
                .create_delegated(
                    self.partition.as_ref(),
                    &workspace,
                    &self.butler_session_id,
                    &title,
                    &session_id,
                )
                .await
            {
                Ok(info) => info,
                Err(e) => {
                    let _ = roster.mark_failed(&session_id, &format!("create failed: {e}"));
                    return Err(ToolFailure::message(format!(
                        "create_session: session creation failed (marked Failed in roster): {e}"
                    )));
                }
            };
            roster.admit(&session_id).map_err(ToolFailure::message)?;

            // 侧边栏同步：会话创建成功后广播 `sessions_changed`，桌面端常驻
            // `/ws/events` 订阅据此 `refreshSessions()`——管家在后台派发的 worker
            // 立刻出现在左侧会话列表（显式标题不触发 autotitle 广播，必须由派发
            // 侧补这一条，否则只能等下一次别的刷新事件）。
            if let Err(err) = self.notifier.event_sender().send(json!({
                "type": "sessions_changed",
                "session_id": session_id.as_str(),
                "session_type": "chat",
            })) {
                tracing::debug!(error = %err, "sessions_changed 无订阅者（正常）");
            }

            // 派发选型接线（§2.2）：切绑广场专家（写 handle 提示词槽 +
            // SessionMeta.agent_type，下轮 start_run 生效）。未知/绑定失败回退
            // 主智能体，不阻断派发——台账同步清除记录留痕。
            let mut effective_agent: Option<String> = None;
            if let Some(at) = &agent_type {
                match svc
                    .set_agent(self.partition.as_ref(), &session_id, Some(at))
                    .await
                {
                    Ok(()) => effective_agent = Some(at.clone()),
                    Err(e) => {
                        let _ = roster.set_agent_type(&session_id, None);
                        tracing::warn!(
                            session = %session_id,
                            agent_type = %at,
                            error = %e,
                            "create_session: 指定专家绑定失败，回退主智能体"
                        );
                    }
                }
            }

            // 三段式 ③：投递（RunInput 入队成功 → Running）。投递前检索记忆
            // 生成委派摘要（FR-9.2 + A2-2）：全局库 + butler 会话工作区项目库
            // （butler 沉淀教训的落点）+ 委派工作区项目库（worker 记忆同库共
            // 享）。空库 / 无命中 / 解析失败一律降级为不注入（None），委派流
            // 程永不因记忆层阻塞。
            let context = svc.memory().and_then(|memory| {
                let butler_ws =
                    svc.session_workspace(self.partition.as_ref(), &self.butler_session_id);
                let mut roots: Vec<&std::path::Path> = Vec::new();
                if let Some(ws) = &butler_ws {
                    roots.push(ws.as_path());
                }
                roots.push(std::path::Path::new(&workspace));
                crate::butler::memory_brief::recall_for_task(
                    memory,
                    self.partition.as_ref(),
                    &task,
                    &roots,
                )
            });
            match svc
                .send_delegated_with_context(self.partition.as_ref(), &session_id, task, false, context)
                .await
            {
                Ok(_) => {}
                Err(e) => {
                    let _ = roster.mark_failed(&session_id, &format!("task delivery failed: {e}"));
                    return Err(ToolFailure::message(format!(
                        "create_session: session {} created but task delivery failed (marked Failed in roster): {e}",
                        info.id
                    )));
                }
            }
            roster
                .mark_running(&session_id)
                .map_err(ToolFailure::message)?;

            // 结果文本让模型感知选型落地情况（绑定成功/回退/未指定）。
            let agent_note = match (&effective_agent, &agent_type) {
                (Some(at), _) => format!(", agent={at}"),
                (None, Some(_)) => {
                    ", agent=general worker (specialist binding failed, fell back)".to_string()
                }
                (None, None) => String::new(),
            };
            let initiative_note = initiative
                .as_deref()
                .map(|i| format!(", initiative={i}"))
                .unwrap_or_default();
            Ok(text_result(
                format!(
                    "Worker dispatched: session_id={info_id} (workspace={workspace}, roster Running{agent_note}{initiative_note})",
                    info_id = info.id
                ),
                json!({
                    "session_id": info.id,
                    "title": title,
                    "workspace": workspace,
                    "status": "Running",
                    "agent_type": effective_agent,
                    "initiative": initiative,
                }),
            ))
        })
    }
}
