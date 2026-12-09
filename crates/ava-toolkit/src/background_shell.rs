//! BackgroundShell — 后台命令任务管理工具（对齐 dsh tool-bash 的最小结果面）。
//!
//! 与 `run_in_background`（RunShell 的 `run_in_background: true` 分支）配套：
//! 启动后台命令后返回 `task_id`（`bash-N`），本工具支持四种动作：
//! - `output`：读输出。不带 `offset` 走 registry 托管消费游标（增量不重复，
//!   零簿记）；带 `offset` 为观察式偏移读（不推进游标）。
//! - `wait`：有界原地等待（`timeout_seconds` 上限 120）。settle 即返回终态，
//!   超时返回 `status:"timeout"`（正常结果，非错误）。
//! - `kill`：请求终止（reason 进入终态 detail）。
//! - `list`：列出**本会话**（owner 隔离）的全部任务。
//!
//! 完成通知由会话自动注入——请用 `wait` 或等通知，勿以 sleep 轮询 `output`。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;

use crate::background::BackgroundManager;
use crate::jobs::{JobId, JobStatus, SessionId};
use crate::native::finalize;

/// `wait` 的等待上限（秒）。
const WAIT_MAX_SECONDS: u64 = 120;
/// `wait` 的默认等待（秒）。
const WAIT_DEFAULT_SECONDS: u64 = 30;

/// BackgroundShell。
pub struct BackgroundShell {
    registry: Arc<crate::jobs::JobRegistry>,
    owner: SessionId,
}

impl BackgroundShell {
    pub fn new(manager: Arc<BackgroundManager>, owner: SessionId) -> Self {
        Self { registry: manager.registry(), owner }
    }
}

impl AgentTool for BackgroundShell {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "BackgroundShell".into(),
            description: Some(
                "Manage background jobs started with run_in_background: true. \
                 action=output reads new output since your last read (or an explicit byte \
                 offset); action=wait blocks up to timeout_seconds (max 120) for the job to \
                 finish; action=kill terminates a job; action=list shows this session's jobs. \
                 Completion is also notified automatically — wait or await the notification \
                 instead of polling output with sleep loops."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["output", "wait", "kill", "list"] },
                    "task_id": { "type": "string", "description": "Job id from run_in_background (e.g. \"bash-1\"); required for output/wait/kill." },
                    "offset": { "type": "integer", "description": "Byte offset for action=output; omit to continue from your last read." },
                    "timeout_seconds": { "type": "integer", "description": "Max wait seconds for action=wait (default 30, max 120)." },
                    "reason": { "type": "string", "description": "Why the job is killed (action=kill); recorded in the final status." }
                },
                "required": ["action"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "shell".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let registry = Arc::clone(&self.registry);
        let owner = self.owner.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_shell(&registry, &owner, arguments).await.map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// 解析 `bash-N` 形式的任务入参。
fn parse_task_id(arguments: &Value, action: &str) -> Result<JobId, String> {
    let raw = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("background_shell: missing task_id for action={action}"))?;
    JobId::parse(raw).ok_or_else(|| format!("background_shell: invalid task_id '{raw}' (expected bash-N)"))
}

/// 把任务投影与输出读合并为响应 JSON（`log_file`：settle 转存路径，越界复查用）。
fn job_payload(
    id: JobId,
    status: JobStatus,
    exit_code: Option<i32>,
    read: Value,
    log_file: Option<&str>,
) -> Value {
    let mut out = json!({
        "task_id": id.to_string(),
        "status": status.as_str(),
        "exit_code": exit_code,
    });
    if let Value::Object(map) = read {
        for (k, v) in map {
            out[k] = v;
        }
    }
    if let Some(path) = log_file {
        out["log_file"] = json!(path);
    }
    out
}

/// 输出读结果 → JSON 片段（拼接正文 + 游标坐标 + lossy 标注）。
fn read_payload(read: crate::jobs::RingRead) -> Value {
    let text: String = read.chunks.iter().map(|c| c.text.as_str()).collect();
    json!({
        "output": text,
        "next_offset": read.next,
        "truncated_start": read.lossy,
    })
}

/// lossy（环内丢头）时的复查提示：全量日志已转存的路径（若有）。
fn lossy_hint(log_file: Option<&str>) -> Value {
    match log_file {
        Some(path) => {
            json!(format!("earlier output was dropped from the in-memory ring; \
                           the full log is available at {path}"))
        }
        None => json!("earlier output was dropped from the in-memory ring"),
    }
}

/// BackgroundShell 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_shell(
    registry: &Arc<crate::jobs::JobRegistry>,
    owner: &SessionId,
    arguments: Value,
) -> Result<Value, String> {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .ok_or("background_shell: missing action")?;
    match action {
        "list" => {
            let jobs: Vec<Value> = registry
                .list(owner)
                .into_iter()
                .map(|v| {
                    let finished = v.finished_at.unwrap_or(v.started_at);
                    json!({
                        "task_id": v.id.to_string(),
                        "command": v.label,
                        "status": v.status.as_str(),
                        "exit_code": v.outcome.as_ref().and_then(|o| o.exit_code),
                        "secs_running": finished.saturating_sub(v.started_at) / 1000,
                    })
                })
                .collect();
            Ok(json!({ "jobs": jobs }))
        }
        "output" => {
            let id = parse_task_id(&arguments, action)?;
            let view = registry.get(&id, owner).map_err(|e| e.to_string())?;
            let read = match arguments.get("offset").and_then(Value::as_u64) {
                Some(offset) => registry.read_at(&id, owner, offset).map_err(|e| e.to_string())?,
                None => registry.read(&id, owner).map_err(|e| e.to_string())?,
            };
            let exit_code = view.outcome.as_ref().and_then(|o| o.exit_code);
            let truncated = read.lossy;
            let mut payload = job_payload(
                id,
                view.status,
                exit_code,
                read_payload(read),
                view.log_file.as_deref(),
            );
            if truncated {
                payload["detail"] = lossy_hint(view.log_file.as_deref());
            }
            Ok(payload)
        }
        "wait" => {
            let id = parse_task_id(&arguments, action)?;
            let seconds = arguments
                .get("timeout_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(WAIT_DEFAULT_SECONDS)
                .min(WAIT_MAX_SECONDS);
            let view =
                registry.wait(&id, owner, Duration::from_secs(seconds)).await.map_err(|e| e.to_string())?;
            if view.status.is_terminal() {
                // 已收尾：终态 + 本次等待期间未消费的输出一并带回。
                let read = registry.read(&id, owner).map_err(|e| e.to_string())?;
                let exit_code = view.outcome.as_ref().and_then(|o| o.exit_code);
                let truncated = read.lossy;
                let mut payload = job_payload(
                    id,
                    view.status,
                    exit_code,
                    read_payload(read),
                    view.log_file.as_deref(),
                );
                if truncated {
                    payload["detail"] = lossy_hint(view.log_file.as_deref());
                }
                Ok(payload)
            } else {
                Ok(json!({
                    "task_id": id.to_string(),
                    "status": "timeout",
                    "detail": format!(
                        "wait timed out after {seconds}s; the job is still running and will \
                         notify on completion. Do NOT poll output in a sleep loop."),
                }))
            }
        }
        "kill" => {
            let id = parse_task_id(&arguments, action)?;
            let reason = arguments
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("killed via BackgroundShell");
            match registry
                .kill(&id, owner, reason, crate::jobs::KillOrigin::Model)
                .map_err(|e| e.to_string())?
            {
                crate::jobs::KillResult::Requested => Ok(json!({
                    "task_id": id.to_string(),
                    "killed": true,
                    "status": JobStatus::Stopping.as_str(),
                })),
                crate::jobs::KillResult::AlreadyFinished => {
                    let view = registry.get(&id, owner).map_err(|e| e.to_string())?;
                    Ok(json!({
                        "task_id": id.to_string(),
                        "killed": false,
                        "status": view.status.as_str(),
                    }))
                }
            }
        }
        other => Err(format!(
            "background_shell: unknown action '{other}' (expected output|wait|kill|list)"
        )),
    }
}

#[cfg(test)]
#[path = "background_shell_tests.rs"]
mod tests;
