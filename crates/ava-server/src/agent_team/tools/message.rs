//! 成员消息工具：`TeamSendMessage`（定向 / 公共）。

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::ToolCall;

use super::{native_result, MemberMessage, TeamToolBase};

/// 消息正文长度上限（16KB，按字节计）。
const MEMBER_MESSAGE_MAX_BYTES: usize = 16 * 1024;

/// `TeamSendMessage` — 成员消息（定向 / 公共）。
///
/// 成员间的协作通道，两种投递范围：
/// - **定向**（给 `target_member_id`）：消息经独立通道由调度器落团队协调日志
///   （`member_message`），目标成员在**下一个轮转回合**的黑板输入中看到全文
///   （并行模式读轮开始快照 → 下轮可见，与 dsh step boundary 语义一致）；发送者
///   看到回执，其余成员只看到「信封」摘要（谁给谁发了消息）。
/// - **公共**（省略 `target_member_id`）：全员在下一轮黑板输入中看到全文，
///   用于宣告结论、同步决策等需要全队知晓的信息。
///
/// 禁自消息、限长（16KB）、目标须在花名册内（对齐 TeamTaskCreate 的 assignee 校验）。
pub(crate) struct TeamSendMessage {
    base: TeamToolBase,
}

impl AgentTool for TeamSendMessage {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        // 花名册注入描述：模型据此选择有意义的目标（不知道队友就无法定向）。
        let mut description = "Send a message to the team. **Default to a public message**: omit \
             `target_member_id` so every member sees the full text on their next turn — use it \
             for conclusions, decisions, findings, progress, blockers and risks. This is the \
             team's main information channel and the only way teammates learn what you did. \
             Provide `target_member_id` only when a specific member must take action \
             (assigning work, requesting data, confirming a handoff, aligning acceptance \
             criteria); other members then see only an envelope summary. Arguments: \
             { target_member_id?, content }. Max content size: 16KB."
            .to_string();
        if !self.base.roster.is_empty() {
            description.push_str(&format!(
                "\n\nTeam members eligible as target:\n{}",
                self.base.roster_summary()
            ));
        }
        ava_providers::types::ToolDefinition {
            name: "TeamSendMessage".into(),
            description: Some(description),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target_member_id": {
                        "type": "string",
                        "description": "Target member id (must be a team member; cannot be yourself). Omit to post a public message visible to all members."
                    },
                    "content": { "type": "string", "description": "Message body (max 16KB)." }
                },
                "required": ["content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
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

impl TeamSendMessage {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体：校验 → 经通道交调度器落盘（落盘即确认，不等模型处理）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        // 省略 target → 公共消息（全员可见全文）。
        let target = arguments
            .get("target_member_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| "TeamSendMessage: missing `content`".to_string())?
            .to_string();
        if let Some(target) = target.as_deref() {
            if target == self.base.member_id {
                return Err("TeamSendMessage: 不能给自己发送定向消息".into());
            }
            let roster_ids = self.base.roster_ids();
            if !roster_ids.is_empty() && !roster_ids.contains(&target.to_string()) {
                return Err(format!(
                    "TeamSendMessage: 目标成员 {target} 不在团队花名册内，可选：{}",
                    roster_ids.join("、")
                ));
            }
        }
        if content.trim().is_empty() {
            return Err("TeamSendMessage: 消息正文不能为空".into());
        }
        if content.len() > MEMBER_MESSAGE_MAX_BYTES {
            return Err(format!(
                "TeamSendMessage: 消息正文超长（{} 字节，上限 {MEMBER_MESSAGE_MAX_BYTES}），请精简后重发",
                content.len()
            ));
        }
        let tx = self
            .base
            .messages
            .as_ref()
            .ok_or_else(|| "TeamSendMessage: 消息通道未装配".to_string())?;
        tx.send(MemberMessage {
            sender_id: self.base.member_id.clone(),
            target_id: target.clone(),
            content,
        })
        .map_err(|_| "TeamSendMessage: 团队已停止运行，消息未送达".to_string())?;
        Ok(match target {
            Some(target) => json!({ "ok": true, "delivered": true, "target": target }),
            None => json!({ "ok": true, "delivered": true, "scope": "public" }),
        })
    }
}
