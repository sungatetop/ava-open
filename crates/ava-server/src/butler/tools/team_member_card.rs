//! `team_member_card` 工具（ADR-013 D1 阶段 B）：向用户发一张拟建团队成员卡
//! （或按 `card_id` 更新既有卡），落 butler 对话日志并广播 `butler_conversation`
//! 事件。成员卡是可交互结构化卡片（名称/角色/职责/模型），用户在卡片上编辑/
//! 移除（经 PUT /v1/butler/conversation/card 直接改写条目）；全部成员就位后
//! 管家再经 `team_summary_card` 发团队汇总卡并等待用户确认——**逐一建卡、
//! 用户随时调整**是 W1 弹层向导的对话式替代。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::{next_uuid, UserPartition};
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{arg_str, broadcast_entry, text_result};
use crate::butler::conversation::{append_in, load_in, update_in, ConversationEntry, TeamCardMeta};
use crate::butler::notification::Notifier;
use crate::utils::now_str;

pub(super) struct TeamMemberCardTool {
    notifier: Arc<Notifier>,
    /// butler 座位分区（P5）：对话日志按该分区读写。
    partition: Arc<UserPartition>,
}

impl TeamMemberCardTool {
    pub(super) fn new(notifier: Arc<Notifier>, partition: Arc<UserPartition>) -> Self {
        Self {
            notifier,
            partition,
        }
    }
}

/// 从条目提取成员卡载荷（`kind`/`card_type` 双重校验）。
fn member_payload(entry: &ConversationEntry) -> Result<&TeamCardMeta, ToolFailure> {
    let card = entry.card.as_ref().ok_or_else(|| {
        ToolFailure::message(format!("team_member_card: entry {} has no card", entry.id))
    })?;
    match card {
        card @ TeamCardMeta::Member { .. } if entry.kind == "team_member_card" => Ok(card),
        _ => Err(ToolFailure::message(format!(
            "team_member_card: entry {} is not a member card",
            entry.id
        ))),
    }
}

impl AgentTool for TeamMemberCardTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "team_member_card".to_string(),
            description: Some(
                "Issue one team-member card to the user for review (card shows name/role/\
                 background/model; the user can edit or remove members on the card). Call it \
                 once per member while assembling a team. To revise an existing card, pass its \
                 card_id (returned by the previous call) and only the fields to change; name \
                 becomes optional then. After all members are in place, call team_summary_card \
                 and then WAIT for the user to confirm on the team card before anything starts."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Member name (required on create; on update omit to keep unchanged)"
                    },
                    "role": {
                        "type": "string",
                        "enum": ["planner", "worker", "moderator", "participant", "observer"],
                        "description": "Team role: planner plans/decomposes; worker executes; \
                                        moderator hosts debates/meetings; participant discusses; \
                                        observer watches silently"
                    },
                    "background": {
                        "type": "string",
                        "description": "Member responsibility/expertise in one or two sentences (optional)"
                    },
                    "model": {
                        "type": "string",
                        "description": "Independent model for this member (optional; omit to follow \
                                        the default model)"
                    },
                    "card_id": {
                        "type": "string",
                        "description": "Existing member-card id to update (optional; when given only \
                                        the provided fields are overwritten)"
                    }
                },
                "required": ["role"]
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
                return Err(ToolFailure::message("team_member_card: cancelled"));
            }
            let args: &Value = &call.arguments;
            let role = arg_str(args, "role").map(str::trim).unwrap_or("");
            if !matches!(
                role,
                "planner" | "worker" | "moderator" | "participant" | "observer"
            ) {
                return Err(ToolFailure::message(format!(
                    "team_member_card: unknown role {role:?} \
                     (planner|worker|moderator|participant|observer)"
                )));
            }
            let name = arg_str(args, "name")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let background = arg_str(args, "background")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let model = arg_str(args, "model")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let entry = match arg_str(args, "card_id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(card_id) => self.update_card(card_id, name, role, background, model)?,
                None => {
                    let name = name.ok_or_else(|| {
                        ToolFailure::message("team_member_card: 'name' is required")
                    })?;
                    self.create_card(name, role.to_string(), background, model)?
                }
            };
            broadcast_entry(&self.notifier, &entry);
            Ok(text_result(
                format!(
                    "Member card issued (card_id: {}). The user can edit or remove members on \
                     the card. Continue with remaining members, or call team_summary_card once \
                     all members are in place — then WAIT for the user's confirmation on the \
                     team card before anything starts.",
                    entry.id
                ),
                json!({ "entry_id": entry.id }),
            ))
        })
    }
}

impl TeamMemberCardTool {
    /// 新建成员卡条目并落盘。
    fn create_card(
        &self,
        name: String,
        role: String,
        background: Option<String>,
        model: Option<String>,
    ) -> Result<ConversationEntry, ToolFailure> {
        let card = TeamCardMeta::Member {
            name,
            role,
            background,
            model,
            removed: false,
        };
        let entry = ConversationEntry {
            id: next_uuid(),
            role: "butler".to_string(),
            kind: "team_member_card".to_string(),
            content: card.summary(),
            level: None,
            session_id: None,
            proposal: None,
            card: Some(card),
            ts: now_str(),
        };
        append_in(&self.partition, &entry)
            .map_err(|e| ToolFailure::message(format!("team_member_card: {e}")))?;
        Ok(entry)
    }

    /// 更新既有成员卡（定位条目校验后原位改写；provided 字段覆盖，其余保留）。
    fn update_card(
        &self,
        card_id: &str,
        name: Option<String>,
        role: &str,
        background: Option<String>,
        model: Option<String>,
    ) -> Result<ConversationEntry, ToolFailure> {
        let existing = load_in(&self.partition)
            .into_iter()
            .find(|e| e.id == card_id);
        let Some(existing) = existing else {
            return Err(ToolFailure::message(format!(
                "team_member_card: card {card_id} not found"
            )));
        };
        let payload = member_payload(&existing)?;
        if let TeamCardMeta::Member { removed: true, .. } = payload {
            return Err(ToolFailure::message(format!(
                "team_member_card: card {card_id} was removed and cannot be updated"
            )));
        }
        update_in(&self.partition, card_id, |e| {
            if let Some(TeamCardMeta::Member {
                name: card_name,
                role: card_role,
                background: card_bg,
                model: card_model,
                ..
            }) = e.card.as_mut()
            {
                if let Some(v) = &name {
                    *card_name = v.clone();
                }
                *card_role = role.to_string();
                if let Some(v) = &background {
                    *card_bg = Some(v.clone());
                }
                if let Some(v) = &model {
                    *card_model = Some(v.clone());
                }
            }
            e.content = e.card.as_ref().map(TeamCardMeta::summary).unwrap_or_default();
        })
        .map_err(|e| ToolFailure::message(format!("team_member_card: {e}")))?
        .ok_or_else(|| ToolFailure::message(format!("team_member_card: card {card_id} not found")))
    }
}
