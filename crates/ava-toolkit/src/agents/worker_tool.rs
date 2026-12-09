//! WorkerTool — 后台 worker agent。
//!
//! 任务交给 `TaskRegistry`
//! 后台执行（`tokio::spawn`），立即返回 `task_id`，不阻塞主循环；结果稍后通过
//! `TaskStatus` 查询或完成事件回收。从 `ava-agents` 迁移至 `ava-toolkit`（工具实现层）。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查 + 后台 run 经
//! `SubAgentOptions::cancel` 级联父令牌（会话停止即中止后台 worker），执行体
//! 收口为 `run_worker` / `run_task_status` 自由函数（错误保持 `String`，统一
//! `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::agents::{SubAgentHost, SubAgentOptions, TaskRegistry, TaskStatus};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolPresentation, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;

use crate::native::finalize;

/// 后台 worker 完成回调（M9c，server 装配转 follow-up `<task-notification>`）：
/// 参数为 `(task_id, agent_id, status, output)`——`agent_id` 为子代理 sidechain
/// 会话 id（`None` = 宿主未回填），`status` = completed / failed。
pub type WorkerNotify = Arc<dyn Fn(&str, Option<&str>, &str, &str) + Send + Sync>;

/// WorkerTool。
pub struct WorkerTool {
    host: Arc<dyn SubAgentHost>,
    registry: Arc<TaskRegistry>,
    on_complete: Option<WorkerNotify>,
}

impl WorkerTool {
    pub fn new(host: Arc<dyn SubAgentHost>, registry: Arc<TaskRegistry>) -> Self {
        Self { host, registry, on_complete: None }
    }

    /// 附带完成回调（任务完成/失败时触发一次；取消不触发）。
    pub fn with_on_complete(mut self, on_complete: WorkerNotify) -> Self {
        self.on_complete = Some(on_complete);
        self
    }
}

impl AgentTool for WorkerTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Worker".into(),
            description: Some(
                "Launch a background worker agent for long-running or parallelizable work. \
                 Returns a task_id immediately and the worker runs in the background; its \
                 completion (or failure) is automatically delivered to your next turn as a \
                 task-notification with the output — no polling needed. Use TaskStatus with \
                 the task_id only when you explicitly want to block and wait for the result now."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Self-contained instruction for the worker." },
                    "structuredOutput": { "type": "boolean" }
                },
                "required": ["prompt"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    fn prompt_snippet(&self) -> Option<String> {
        Some("Launch a background worker agent (async; completion auto-delivered to your next turn)".into())
    }

    fn prompt_guidelines(&self) -> Vec<String> {
        vec![
            "Use Worker for long-running or parallelizable work you do not need immediately: \
             it returns a task_id right away and the result is auto-delivered to your next \
             turn as a task-notification — do not poll TaskStatus to check on it."
                .to_string(),
            "Write the `prompt` self-contained (file paths, constraints, expected deliverable) \
             since the worker starts from an empty context."
                .to_string(),
        ]
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let host = Arc::clone(&self.host);
        let registry = Arc::clone(&self.registry);
        let on_complete = self.on_complete.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_worker(host, registry, on_complete, arguments, cancel)
                .map_err(ToolFailure::message)?;
            Ok(value)
        })
    }
}

/// WorkerTool 执行体（错误保持 `String`，由 execute 统一映射）。
fn run_worker(
    host: Arc<dyn SubAgentHost>,
    registry: Arc<TaskRegistry>,
    on_complete: Option<WorkerNotify>,
    arguments: Value,
    cancel: CancellationToken,
) -> Result<AgentToolResult, String> {
    let prompt = arguments.get("prompt").and_then(Value::as_str).ok_or("Worker: missing prompt")?;
    let structured = arguments.get("structuredOutput").and_then(Value::as_bool).unwrap_or(false);
    let (task_id, handle) = registry.register("worker");

    let prompt = prompt.to_string();
    let task_id_for_closure = task_id.clone();
    // 将 handle 移入闭包，使其持有的取消 sender 在任务运行期间保持存活，
    // 避免 watch 通道被关闭导致 select! 误判取消。
    tokio::spawn(async move {
        let mut cancelled = handle.cancelled();
        // 检查是否已在启动前被取消。
        if *cancelled.borrow() {
            registry.cancel_task(&task_id_for_closure);
            return;
        }
        // 固定派发 worker 定义（全量工具后台语义）；未知类型由宿主目录校验硬失败。
        let opts = SubAgentOptions {
            agent_type: Some("worker".to_string()),
            structured_output: structured,
            // 父 run 取消令牌随调用下发：会话停止经宿主 child_token 级联中止后台 run。
            cancel: Some(cancel.clone()),
            ..Default::default()
        };
        let result = tokio::select! {
            r = host.run_simple(&prompt, opts) => r,
            _ = cancelled.changed() => {
                if *cancelled.borrow() {
                    registry.cancel_task(&task_id_for_closure);
                    return;
                }
                return;
            }
        };
        // 父级取消（会话停止）触发的提前收尾：任务记 Cancelled，不发完成通知。
        if cancel.is_cancelled() {
            registry.cancel_task(&task_id_for_closure);
            return;
        }
        // 完成通知（M9c）：完成/失败各触发一次（取消路径已提前 return）。
        let (agent_id, status, output) = match result {
            Ok(r) if r.kind != "dead" => {
                registry.complete_with_output(&task_id_for_closure, r.output.clone());
                (r.agent_id, "completed", r.output)
            }
            Ok(r) => {
                registry.fail(&task_id_for_closure, r.output.clone());
                (r.agent_id, "failed", r.output)
            }
            Err(e) => {
                registry.fail(&task_id_for_closure, e.clone());
                (None, "failed", e)
            }
        };
        if let Some(notify) = &on_complete {
            notify(&task_id_for_closure, agent_id.as_deref(), status, &output);
        }
    });

    // presentation 声明（S7）：后台任务创建自带宣告（`task_created`）。
    Ok(finalize(json!({ "task_id": task_id })).with_presentation(vec![
        ToolPresentation::TaskCreated { task_id, kind: "worker".into() },
    ]))
}

/// 任务状态查询工具（与 WorkerTool 配套）。
pub struct TaskStatusTool {
    registry: Arc<TaskRegistry>,
}

impl TaskStatusTool {
    pub fn new(registry: Arc<TaskRegistry>) -> Self {
        Self { registry }
    }
}

impl AgentTool for TaskStatusTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "TaskStatus".into(),
            description: Some(
                "Query the status and result of a background worker task by task_id. \
                 By default blocks until the task completes (up to `timeout` ms) and returns \
                 the final output. Set `block=false` for a non-blocking status check."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "block": { "type": "boolean", "description": "If true (default), wait for completion and return output. If false, return current status immediately." },
                    "timeout": { "type": "integer", "description": "Max wait time in ms (default 30000, max 600000)." }
                },
                "required": ["task_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let registry = Arc::clone(&self.registry);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_task_status(&registry, arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(value)
        })
    }
}

/// TaskStatusTool 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_task_status(registry: &TaskRegistry, arguments: Value) -> Result<AgentToolResult, String> {
    let task_id = arguments.get("task_id").and_then(Value::as_str).ok_or("TaskStatus: missing task_id")?;
    let block = arguments.get("block").and_then(Value::as_bool).unwrap_or(true);
    let timeout_ms = arguments
        .get("timeout")
        .and_then(Value::as_u64)
        .map(|v| v.min(600_000))
        .unwrap_or(30_000);

    // 非阻塞：立即返回当前状态。
    if !block {
        return snapshot(registry, task_id).map(with_task_end_presentation);
    }

    // 阻塞：等 per-task 完成通知（P1-3，终态转移瞬间唤醒）或超时；状态以
    // 注册表为准（先查后等，迟到订阅首查即得终态），50ms 轮询退役。
    let Some(mut done) = registry.done_watch(task_id) else {
        return Err(format!("unknown task: {task_id}"));
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        if let Some(info) = registry.get(task_id) {
            if info.status != TaskStatus::Running {
                return Ok(with_task_end_presentation(json!({
                    "task_id": info.id,
                    "status": info.status,
                    "error": info.error,
                    "output": info.output,
                    "timed_out": false,
                })));
            }
        } else {
            return Err(format!("unknown task: {task_id}"));
        }
        if std::time::Instant::now() >= deadline {
            return snapshot(registry, task_id).map(|mut v| {
                v["timed_out"] = json!(true);
                with_task_end_presentation(v)
            });
        }
        tokio::select! {
            // 终态唤醒后回查状态；sender 与注册表同寿命，changed() 不会 Err。
            _ = done.changed() => {}
            _ = tokio::time::sleep(deadline.saturating_duration_since(std::time::Instant::now())) => {}
        }
    }
}

/// 取当前任务状态快照（非阻塞返回）。
fn snapshot(registry: &TaskRegistry, task_id: &str) -> Result<Value, String> {
    match registry.get(task_id) {
        Some(info) => Ok(json!({
            "task_id": info.id,
            "status": info.status,
            "error": info.error,
            "output": info.output,
            "timed_out": false,
        })),
        None => Err(format!("unknown task: {task_id}")),
    }
}

/// 终态观测附带 presentation 声明（S7）：status 为 completed / failed 时声明
/// `task_end`（2/3 态 outcome，终态携带原因）；running / cancelled 不宣告。
/// 观测语义：事件随 TaskStatus 查询发射（后台任务完成的原生通知走 M9c
/// `<task-notification>` follow-up，不入事件流），重复查询重复声明（live-only）。
fn with_task_end_presentation(value: Value) -> AgentToolResult {
    let status = value.get("status").and_then(Value::as_str).unwrap_or_default();
    match status {
        "completed" | "failed" => {
            let declaration = ToolPresentation::TaskEnd {
                task_id: value.get("task_id").and_then(Value::as_str).unwrap_or_default().into(),
                outcome: status.into(),
                error: value.get("error").and_then(Value::as_str).map(String::from),
            };
            finalize(value).with_presentation(vec![declaration])
        }
        _ => finalize(value),
    }
}