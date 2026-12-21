//! `read_team_messages` 工具（团队消息流只读拉取，ADR-010 D3）。
//!
//! 运行期摘要回流（ADR-010 D1/D2）只推送可监督事件；本工具补齐「按需看全量」：
//! 管家要回答「团队刚才聊了什么 / 某成员说了什么」时，经同一数据源
//! （`AgentTeamService::messages`，与 `GET /v1/agent-teams/{team_id}/messages`
//! 同一投影函数）拉取团队消息流，管家视角 = 用户视角，无两套语义。
//!
//! 只读；缺省取尾部窗口（最近消息优先），每条内容按字符截断。

use std::path::Path;
use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{arg_str, resolve_workspace_in, text_result};
use crate::agent_team::AgentTeamService;
use crate::sessions::MessageDto;

/// 缺省返回尾部条数。
const DEFAULT_LIMIT: usize = 40;

/// 单次返回条数上限。
const MAX_LIMIT: usize = 200;

/// 单条消息内容截断（字符，防中文多字节截半）。
const CONTENT_MAX_CHARS: usize = 240;

pub(super) struct ReadTeamMessagesTool {
    teams: Arc<AgentTeamService>,
    /// butler 座位分区（P5）：团队元数据读一律走该分区。
    partition: Arc<UserPartition>,
}

impl ReadTeamMessagesTool {
    pub(super) fn new(teams: Arc<AgentTeamService>, partition: Arc<UserPartition>) -> Self {
        Self { teams, partition }
    }

    /// 单条消息渲染行（模型面）：时间 + 发送者 + 截断内容。
    fn message_line(dto: &MessageDto) -> String {
        let sender = dto.sender.clone().unwrap_or_else(|| dto.role.clone());
        let body = super::truncate_title(&dto.content, CONTENT_MAX_CHARS);
        match dto.role.as_str() {
            "tool" => format!(
                "\n[{}] tool {} ({}): {body}",
                dto.timestamp,
                dto.tool_name.clone().unwrap_or_default(),
                dto.tool_status.clone().unwrap_or_else(|| "-".to_string()),
            ),
            _ => format!("\n[{}] {sender} ({}): {body}", dto.timestamp, dto.role),
        }
    }

    /// 单条消息结构化视图（UI/日志面）。
    fn message_view(dto: &MessageDto) -> Value {
        json!({
            "timestamp": dto.timestamp,
            "role": dto.role,
            "sender": dto.sender,
            "team_turn": dto.team_turn,
            "tool_name": dto.tool_name,
            "tool_status": dto.tool_status,
            "content": dto.content,
        })
    }
}

impl AgentTool for ReadTeamMessagesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_team_messages".to_string(),
            description: Some(
                "Read the message flow of one agent team (member turns, coordination notices, \
                 deliverable announcements) from the same projection the team UI uses. Pass \
                 team_id (see list_teams); returns the most recent messages in chronological \
                 order with per-message truncation. Use it when a team summary letter arrives \
                 and you need the surrounding context, or the user asks what a team said. \
                 Read-only."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "team_id": {
                        "type": "string",
                        "description": "Team id to read (required; use list_teams to find ids)"
                    },
                    "limit": {
                        "type": "integer",
                        "description": format!("Max messages to return, tail window (default {DEFAULT_LIMIT}, max {MAX_LIMIT})")
                    }
                },
                "required": ["team_id"]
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
                return Err(ToolFailure::message("read_team_messages: cancelled"));
            }
            let team_id = arg_str(&call.arguments, "team_id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolFailure::message("read_team_messages: team_id is required"))?;
            // 激活工作空间与管家其余团队工具同源（active_workspace.json → 缺省隔离区）。
            let ws = resolve_workspace_in(&self.partition, None);
            let all = self
                .teams
                .messages(&self.partition, Path::new(&ws), team_id)
                .map_err(|err| ToolFailure::message(format!("read_team_messages: {err}")))?;

            let limit = call
                .arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(DEFAULT_LIMIT, |n| (n as usize).clamp(1, MAX_LIMIT));
            let total = all.len();
            let skip = total.saturating_sub(limit);
            let window = &all[skip..];

            let mut text = format!(
                "Team {team_id} messages ({total} total, showing last {}):",
                window.len()
            );
            if window.is_empty() {
                text.push_str("\n  (no messages yet)");
            }
            for dto in window {
                text.push_str(&Self::message_line(dto));
            }

            let details = json!({
                "team_id": team_id,
                "workspace": ws,
                "total": total,
                "returned": window.len(),
                "messages": window.iter().map(Self::message_view).collect::<Vec<Value>>(),
            });
            Ok(text_result(text, details))
        })
    }
}
