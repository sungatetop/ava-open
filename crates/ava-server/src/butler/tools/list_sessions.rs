//! `list_sessions` 工具（会话盘点 + A1-1 进度查询）：列出用户的普通会话
//! （标题 / id / 工作区 / 更新时间 / 绑定智能体），供管家在派发前定位已有会话
//! ——避免重复建会话，或为 `send_message_to_session` 取会话 id。
//!
//! `detail=progress`（A1-1）对台账 worker 附加运行态进度（running / 插话队列
//! 深度 / 待审批数 / 近期工具名 / 末条输出摘要）：回答用户「那个任务在干嘛/
//! 进度如何」。只读；非台账会话保持 summary 形态；只回工具名序列与末条摘要，
//! 不回 transcript 原文（结构化状态比消息流可监督）。
//!
//! 只读、限条数、不含消息正文：butler 自身会话由 `SessionService::list`
//! 结构性排除（设计 D1）。

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::{TranscriptBlock, TranscriptItem, UserPartition};
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::super::events::last_assistant_digest;
use super::super::roster::{RosterStore, RosterWorker};
use super::{arg_str, butler_svc, text_result};
use crate::sessions::SessionService;

/// 缺省返回条数（避免长列表挤占管家上下文）。
const DEFAULT_LIMIT: usize = 30;

/// 单次返回条数上限。
const MAX_LIMIT: usize = 100;

/// progress 模式的条数上限（进度字段体量大，防返回体膨胀——实施方案 §7.3）。
const PROGRESS_LIMIT_CAP: usize = 20;

/// 进度面板的近期工具名序列上限（相邻去重后）。
const RECENT_TOOLS_MAX: usize = 8;

/// 进度面板的末条输出摘要截断（字符，与结算信件 digest 同口径）。
const LAST_OUTPUT_MAX_CHARS: usize = 200;

pub(super) struct ListSessionsTool {
    svc: Weak<SessionService>,
    /// butler 座位分区（P5）：会话列表与台账读一律走该分区。
    partition: Arc<UserPartition>,
}

impl ListSessionsTool {
    pub(super) fn new(svc: Weak<SessionService>, partition: Arc<UserPartition>) -> Self {
        Self { svc, partition }
    }
}

impl AgentTool for ListSessionsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "list_sessions".to_string(),
            description: Some(
                "List the user's normal sessions (title/id/workspace/updated time/agent), sorted \
                 by most recent update. Use it to locate existing sessions before dispatching: \
                 when the user says \"continue that XX task\", filter by keywords to find the \
                 session id and continue with send_message_to_session; when the user asks what a \
                 task is doing or its progress, use detail=progress to view the running-state \
                 progress of roster workers. Returns no message bodies."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "workspace": {
                        "type": "string",
                        "description": "Filter by workspace (substring match on path or id, case-insensitive); omit to return all workspaces"
                    },
                    "limit": {
                        "type": "integer",
                        "description": format!("Max entries to return (default {DEFAULT_LIMIT}, max {MAX_LIMIT}; detail=progress caps at {PROGRESS_LIMIT_CAP})")
                    },
                    "detail": {
                        "type": "string",
                        "enum": ["summary", "progress"],
                        "description": "summary=session list (default); progress=adds running-state progress of roster workers (running state/steering queue/pending approvals/recent tools/last output)"
                    }
                },
                "required": []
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
                return Err(ToolFailure::message("list_sessions: cancelled"));
            }
            let svc = butler_svc(&self.svc, "list_sessions")?;
            let args: &Value = &call.arguments;
            let progress = arg_str(args, "detail") == Some("progress");
            let cap = if progress {
                PROGRESS_LIMIT_CAP
            } else {
                MAX_LIMIT
            };
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(DEFAULT_LIMIT, |n| (n as usize).clamp(1, cap));
            let filter = arg_str(args, "workspace")
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty());

            let sessions = svc.list(&self.partition).await;
            let total = sessions.len();
            let matched = sessions
                .into_iter()
                .filter(|s| match &filter {
                    Some(q) => {
                        s.workspace_path.to_lowercase().contains(q)
                            || s.workspace_id.to_lowercase().contains(q)
                    }
                    None => true,
                })
                .collect::<Vec<_>>();
            let shown = matched.iter().take(limit).collect::<Vec<_>>();

            // 台账索引：一次读盘建 session_id → worker（summary 只用于取立项
            // 归属；progress 另加运行态面板；非台账会话保持 summary 形态；
            // 读盘失败降级为空索引，不阻断盘点）。
            let workers: HashMap<String, RosterWorker> = RosterStore::new_in(&self.partition)
                .load()
                .map(|roster| {
                    roster
                        .workers
                        .into_iter()
                        .map(|w| (w.session_id.clone(), w))
                        .collect()
                })
                .unwrap_or_default();
            let rows: Vec<_> = shown
                .iter()
                .map(|s| {
                    let progress = progress
                        .then(|| workers.get(&s.id))
                        .flatten()
                        .map(|w| progress_views(&self.partition, &svc, &s.id, w));
                    (s, progress)
                })
                .collect();

            let details = json!({
                "total": total,
                "matched": matched.len(),
                "limit": limit,
                "sessions": rows
                    .iter()
                    .map(|(s, progress)| {
                        let mut entry = json!({
                            "id": s.id,
                            "title": s.title,
                            "workspace_id": s.workspace_id,
                            "workspace_path": s.workspace_path,
                            "updated_at": s.updated_at,
                            "agent_type": s.agent_type,
                            "session_type": s.session_type,
                        });
                        if let Some((panel, _)) = progress {
                            entry["progress"] = panel.clone();
                        }
                        if let Some(initiative) =
                            workers.get(&s.id).and_then(|w| w.initiative.clone())
                        {
                            entry["initiative"] = json!(initiative);
                        }
                        entry
                    })
                    .collect::<Vec<Value>>(),
            });

            let text = if matched.is_empty() {
                let scope = filter.map_or("all workspaces".to_string(), |q| {
                    format!("workspaces containing \"{q}\"")
                });
                format!("No matching sessions under {scope} ({total} sessions in total).")
            } else {
                let mut text = format!(
                    "{} matched sessions ({} total, sorted by most recent update, showing at most {limit}):",
                    matched.len(),
                    total
                );
                for (i, (s, progress)) in rows.iter().enumerate() {
                    text.push_str(&format!(
                        "\n{}. {} (id: {})",
                        i + 1,
                        if s.title.is_empty() {
                            "(untitled)"
                        } else {
                            &s.title
                        },
                        s.id
                    ));
                    text.push_str(&format!(
                        "\n   Workspace: {} | Updated: {}",
                        s.workspace_path, s.updated_at
                    ));
                    if let Some(agent) = s.agent_type.as_deref() {
                        text.push_str(&format!(" | Agent: {agent}"));
                    }
                    // 立项归属（A3-1）：让管家自查「同一立项下还有哪些子任务在跑」。
                    if let Some(initiative) =
                        workers.get(&s.id).and_then(|w| w.initiative.as_deref())
                    {
                        text.push_str(&format!(" | Initiative: {initiative}"));
                    }
                    if let Some((_, line)) = progress {
                        text.push_str(line);
                    }
                }
                if matched.len() > shown.len() {
                    text.push_str(&format!(
                        "\n({} more not shown; filter by workspace or raise limit)",
                        matched.len() - shown.len()
                    ));
                }
                text
            };

            Ok(text_result(text, details))
        })
    }
}

/// 单个台账 worker 的运行态进度（A1-1）：返回结构化面板（details 面）与文本行
/// （模型面）。running/queue_depth/pending_approvals 均为内存读；近期工具与
/// 末条输出做 transcript 尾读，仅对非终态 worker 填充（终态 worker 的结果已
/// 沉淀在台账 digest，重复尾读只添噪声）。
fn progress_views(
    partition: &UserPartition,
    svc: &SessionService,
    session_id: &str,
    worker: &RosterWorker,
) -> (Value, String) {
    let busy = svc.is_session_busy(session_id);
    // 仅读已加载句柄的插话队列深度：不为一个数字触发会话恢复副作用（运行中
    // 会话必有句柄，实际不缺信息）。
    let queue_depth = svc
        .loaded_handle(session_id)
        .and_then(|handle| handle.steering.clone())
        .map(|queue| queue.queue_depth());
    let active = !worker.status.is_terminal();
    let recent_tools = if active {
        recent_tool_names(partition, session_id, RECENT_TOOLS_MAX)
    } else {
        Vec::new()
    };
    let last_output = active
        .then(|| last_assistant_digest(partition, session_id, LAST_OUTPUT_MAX_CHARS))
        .flatten();

    let panel = json!({
        "running": busy,
        "queue_depth": queue_depth,
        "pending_approvals": svc.pending_approval_count(session_id),
        "recent_tools": recent_tools,
        "last_output": last_output,
    });

    let mut line = format!(
        "\n   Progress: {} | Steering queue: {} | Pending approvals: {}",
        busy.unwrap_or("idle"),
        queue_depth.map_or_else(
            || "unknown (session not loaded)".to_string(),
            |n| n.to_string()
        ),
        svc.pending_approval_count(session_id),
    );
    if !recent_tools.is_empty() {
        line.push_str(&format!(" | Recent tools: {}", recent_tools.join(", ")));
    }
    if let Some(output) = &last_output {
        line.push_str(" | Last output: ");
        line.push_str(output);
    }
    (panel, line)
}

/// transcript 尾读：最近的工具名序列（新→旧，相邻去重，至多 `max` 个）。
/// 只回工具名，不回 transcript 原文（结构化状态比消息流可监督）。
fn recent_tool_names(partition: &UserPartition, session_id: &str, max: usize) -> Vec<String> {
    let Some(path) = crate::utils::find_session_path(partition, session_id) else {
        return Vec::new();
    };
    let Ok(items) = ava_harness::transcript::read_items(&path) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for item in items.iter().rev() {
        let TranscriptItem {
            item_type,
            message: Some(message),
            ..
        } = item
        else {
            continue;
        };
        if item_type != "assistant" {
            continue;
        }
        for block in &message.content {
            if let TranscriptBlock::ToolUse { name, .. } = block {
                if names.last().is_some_and(|last| last == name) {
                    continue;
                }
                names.push(name.clone());
                if names.len() >= max {
                    return names;
                }
            }
        }
    }
    names
}
