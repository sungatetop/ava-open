//! 团队消息检索工具：`TeamMessageRead`。

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::ToolCall;

use super::{native_result, TeamToolBase};

/// 单次检索返回的消息条数上限（防止一次拉回整段历史淹没上下文）。
const MESSAGE_READ_MAX_LIMIT: usize = 50;
/// 单次检索返回的正文总字节上限（超出按条截断，保留最近的消息）。
const MESSAGE_READ_MAX_BYTES: usize = 32 * 1024;

/// `TeamMessageRead` — 按时间 / 成员 / 条数检索团队消息。
///
/// 黑板每轮只重放**最近窗口**的消息（见 `render_board`），更早的历史需要成员
/// 主动检索。本工具从团队协调日志（`team_sessions.jsonl`）读取成员消息
/// （`member_message`：公共 + 定向），支持三种过滤维度：
/// - `since_turn`：只取该轮次及之后的消息（按协调日志条目的显式轮次字段过滤）；
/// - `member_id`：只取该成员**发送**的消息；
/// - `limit`：最多返回条数（默认 20，上限 50），取**最近**的 N 条。
///
/// 可见性：公共消息全员可见；定向消息仅 sender 与 target 可见（其余成员看不到，
/// 与黑板渲染口径一致）。
pub(crate) struct TeamMessageRead {
    base: TeamToolBase,
}

impl AgentTool for TeamMessageRead {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        let mut description = "Read team messages from the coordination log. The board only \
             replays a recent window each turn, so use this to look up earlier messages. \
             Filters: `member_id` (only messages SENT by that member), `since_turn` (only \
             messages sent in or after that team turn), `limit` (max messages, default 20, cap 50; the \
             most recent N are returned). Visibility: public messages are visible to all; \
             directed messages only to their sender and target. Arguments: \
             { member_id?, since_turn?, limit? }."
            .to_string();
        if !self.base.roster.is_empty() {
            description.push_str(&format!(
                "\n\nTeam members (usable as `member_id` filter):\n{}",
                self.base.roster_summary()
            ));
        }
        ava_providers::types::ToolDefinition {
            name: "TeamMessageRead".into(),
            description: Some(description),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "member_id": {
                        "type": "string",
                        "description": "Only return messages sent by this member id."
                    },
                    "since_turn": {
                        "type": "integer",
                        "description": "Only return messages sent in or after this team turn (1-based)."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Max messages to return (default 20, cap 50); the most recent N are kept."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("agent_team")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl TeamMessageRead {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体：读协调日志 → 可见性过滤 → 成员/轮次过滤 → 取最近 limit 条。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let member_filter = arguments
            .get("member_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let since_turn = arguments
            .get("since_turn")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(20)
            .clamp(1, MESSAGE_READ_MAX_LIMIT);

        let session = self.base.store.team_session(&self.base.team_id)?;
        let me = self.base.member_id.as_str();

        let mut picked: Vec<Value> = Vec::new();
        for entry in session.entries() {
            if entry.kind != "member_message" {
                continue;
            }
            // 可见性：公共消息全员可见；定向消息仅 sender / target 可见。
            let visible = match entry.target_id.as_deref() {
                None => true,
                Some(target) => entry.member_id.as_deref() == Some(me) || target == me,
            };
            if !visible {
                continue;
            }
            if let Some(filter) = member_filter.as_deref() {
                if entry.member_id.as_deref() != Some(filter) {
                    continue;
                }
            }
            // 轮次过滤：条目写入时由调度器盖章（1-based）；轮次未知的旧条目在
            // `since_turn` 生效时一律排除（无法判定所属轮次）。
            if let Some(since) = since_turn {
                match entry.turn {
                    Some(t) if t >= since => {}
                    _ => continue,
                }
            }
            picked.push(json!({
                "ts": entry.ts,
                "turn": entry.turn,
                "sender_id": entry.member_id,
                "sender_name": entry.name,
                "target_id": entry.target_id,
                "target_name": entry.target_name,
                "scope": if entry.target_id.is_some() { "directed" } else { "public" },
                "content": entry.text,
            }));
        }

        // 取最近 limit 条（协调日志本身按时间升序）。
        let total = picked.len();
        let start = total.saturating_sub(limit);
        let mut messages: Vec<Value> = picked.split_off(start);

        // 字节预算：从最新往回累加，超限即停（保留最近的消息）。
        let mut used = 0usize;
        let mut kept: Vec<Value> = Vec::new();
        for msg in messages.drain(..).rev() {
            let len = msg
                .get("content")
                .and_then(Value::as_str)
                .map(str::len)
                .unwrap_or(0);
            if used + len > MESSAGE_READ_MAX_BYTES && !kept.is_empty() {
                break;
            }
            used += len;
            kept.push(msg);
        }
        kept.reverse();

        Ok(json!({
            "total_matched": total,
            "returned": kept.len(),
            "truncated": kept.len() < total,
            "messages": kept,
        }))
    }
}
