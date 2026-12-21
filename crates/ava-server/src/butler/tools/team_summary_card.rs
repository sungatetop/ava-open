//! `team_summary_card` 工具（ADR-013 D1 阶段 B）：成员全部就位后向用户发团队
//! 汇总卡（团队名/主题/形态/协调模式/成员列表/工作空间设置），落 butler 对话
//! 日志并广播。团队卡状态 `pending`，用户在卡片上确认后由服务端以卡片为事实
//! 源建团并启动（PUT /v1/butler/conversation/card `confirm_start`）——工具结果
//! 文本与工具描述共同引导管家：**确认前不得开始任何团队操作**。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::{next_uuid, UserPartition};
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{arg_str, broadcast_entry, text_result};
use crate::agent_team::model::{MemberRole, TeamMode};
use crate::butler::conversation::{append_in, load_in, ConversationEntry, TeamCardMeta};
use crate::butler::notification::Notifier;
use crate::utils::now_str;

pub(super) struct TeamSummaryCardTool {
    notifier: Arc<Notifier>,
    /// butler 座位分区（P5）：对话日志按该分区读写。
    partition: Arc<UserPartition>,
}

impl TeamSummaryCardTool {
    pub(super) fn new(notifier: Arc<Notifier>, partition: Arc<UserPartition>) -> Self {
        Self {
            notifier,
            partition,
        }
    }
}

impl AgentTool for TeamSummaryCardTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "team_summary_card".to_string(),
            description: Some(
                "Issue the team summary card once all member cards are in place. The card lists \
                 team name/topic/mode/coordination/members/workspace setting and waits for the \
                 user's confirmation; the team is created and started by the server only after \
                 the user confirms on the card. NEVER start any team action before the user \
                 confirms — just tell the user the card is ready for review."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Team name"
                    },
                    "topic": {
                        "type": "string",
                        "description": "Collaboration topic/goal in one sentence"
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["brainstorm", "debate", "socratic", "meeting", "collaboration"],
                        "description": "Collaboration mode: brainstorm divergent ideas; debate \
                                        pro/con with a moderator; socratic guided questioning; \
                                        meeting structured discussion (needs planner+moderator); \
                                        collaboration task execution (needs planner+participant)"
                    },
                    "coord_mode": {
                        "type": "string",
                        "enum": ["flat", "leader_driven"],
                        "description": "Coordination mode (optional, default flat): flat=all equal; \
                                        leader_driven=the first planner leads and coordinates"
                    },
                    "max_turns": {
                        "type": "integer",
                        "description": "Max discussion rounds (default 10 when omitted; must \
                                        be a positive integer)"
                    },
                    "workdir_mode": {
                        "type": "string",
                        "enum": ["teams_subdir", "workspace_root"],
                        "description": "Workspace mode (optional, default teams_subdir): \
                                        teams_subdir=isolated .teams/<teamId>/ subdir; \
                                        workspace_root=operate directly on the workspace root \
                                        (only one such team may run at a time)"
                    },
                    "workspace_path": {
                        "type": "string",
                        "description": "Workspace path the team belongs to (optional; defaults \
                                        to the current active workspace). Bound at card issuance \
                                        and read-only on the card (ADR-017)."
                    },
                    "member_entry_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Member card ids to include (card_id returned by each \
                                        team_member_card call)"
                    }
                },
                "required": ["name", "topic", "mode", "member_entry_ids"]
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
                return Err(ToolFailure::message("team_summary_card: cancelled"));
            }
            let args: &Value = &call.arguments;
            let parse = |key: &str, allowed: &[&str]| -> Result<String, ToolFailure> {
                let raw = arg_str(args, key).map(str::trim).unwrap_or("");
                if allowed.contains(&raw) {
                    return Ok(raw.to_string());
                }
                Err(ToolFailure::message(format!(
                    "team_summary_card: unknown {key} {raw:?} (one of {allowed:?})"
                )))
            };
            let name = arg_str(args, "name")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolFailure::message("team_summary_card: 'name' is required"))?
                .to_string();
            let topic = arg_str(args, "topic")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolFailure::message("team_summary_card: 'topic' is required"))?
                .to_string();
            let mode = parse("mode", &[
                "brainstorm", "debate", "socratic", "meeting", "collaboration",
            ])?;
            let coord_mode = match arg_str(args, "coord_mode") {
                Some(v) if !v.trim().is_empty() => Some(parse("coord_mode", &["flat", "leader_driven"])?),
                _ => None,
            };
            let workdir_mode = match arg_str(args, "workdir_mode") {
                Some(v) if !v.trim().is_empty() => Some(parse(
                    "workdir_mode",
                    &["teams_subdir", "workspace_root"],
                )?),
                _ => None,
            };
            // 平台语义：max_turns 为正整数、无「无限」（agent_team create 校验
            // 拒 0）——缺省/0 统一归一为缺省档 10（与前端建团表单一致）。
            let max_turns = match args.get("max_turns").and_then(Value::as_u64) {
                Some(n) if n > 0 => Some(n as usize),
                _ => Some(crate::butler::conversation::DEFAULT_TEAM_MAX_TURNS),
            };
            let member_entry_ids: Vec<String> = args
                .get("member_entry_ids")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if member_entry_ids.is_empty() {
                return Err(ToolFailure::message(
                    "team_summary_card: 'member_entry_ids' must list at least one member card id",
                ));
            }

            // 成员引用校验：每个 id 必须指向一张未移除的成员卡（防止模型凭空
            // 编造 id）；缺失的 id 一次性报全。
            let entries = load_in(&self.partition);
            let cards: std::collections::HashMap<String, &ConversationEntry> = entries
                .iter()
                .map(|e| (e.id.clone(), e))
                .collect();
            let invalid: Vec<String> = member_entry_ids
                .iter()
                .filter(|id| match cards.get(*id) {
                    Some(e) => !matches!(
                        e.card.as_ref(),
                        Some(TeamCardMeta::Member { removed: false, .. })
                    ) || e.kind != "team_member_card",
                    None => true,
                })
                .cloned()
                .collect();
            if !invalid.is_empty() {
                return Err(ToolFailure::message(format!(
                    "team_summary_card: member cards not found or removed: {invalid:?}; \
                     use the card_id returned by team_member_card"
                )));
            }

            // 角色组合校验（与 agent_team::service::create 的 validate_role_
            // composition 同规则，提前到发卡时）：组合不合法立即报错让管家当场
            // 修正，而不是等用户确认建团时才失败。worker 不计入 participant。
            let mode_enum = match mode.as_str() {
                "brainstorm" => TeamMode::Brainstorm,
                "debate" => TeamMode::Debate,
                "socratic" => TeamMode::Socratic,
                "meeting" => TeamMode::Meeting,
                _ => TeamMode::Collaboration,
            };
            let roles: Vec<MemberRole> = member_entry_ids
                .iter()
                .filter_map(|id| cards.get(id).and_then(|e| e.card.as_ref()))
                .filter_map(|card| match card {
                    TeamCardMeta::Member { role, .. } => serde_json::from_value(json!(role)).ok(),
                    _ => None,
                })
                .collect();
            let (need_planner, need_moderator, min_participants) =
                mode_enum.role_requirements();
            let has_planner = roles.contains(&MemberRole::Planner);
            let has_moderator = roles.contains(&MemberRole::Moderator);
            let participants = roles
                .iter()
                .filter(|r| **r == MemberRole::Participant)
                .count();
            if (need_planner && !has_planner)
                || (need_moderator && !has_moderator)
                || participants < min_participants
            {
                return Err(ToolFailure::message(format!(
                    "team_summary_card: role composition does not satisfy {} mode \
                     (needs planner: {need_planner}, moderator: {need_moderator}, \
                     at least {min_participants} participant(s); worker does not count \
                     as participant). Fix member card roles (have the user edit them on \
                     the card, or issue corrected member cards) and re-issue this card.",
                    mode_enum.label()
                )));
            }

            // 工作区绑定（ADR-017 D1）：发卡时固定当前激活工作区（缺省回退
            // 默认工作区），也可由调用方显式指定；落盘去掉 Windows verbatim 前缀。
            let workspace_path = {
                let raw = arg_str(args, "workspace_path")
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let resolved = super::resolve_workspace_in(&self.partition, raw);
                Some(ava_harness::transcript::strip_verbatim_prefix(&resolved))
            };
            let card = TeamCardMeta::Team {
                name,
                topic,
                mode,
                coord_mode,
                max_turns,
                workdir_mode,
                workspace_path,
                member_entry_ids: member_entry_ids.clone(),
                status: "pending".to_string(),
                team_id: None,
            };
            let entry = ConversationEntry {
                id: next_uuid(),
                role: "butler".to_string(),
                kind: "team_card".to_string(),
                content: card.summary(),
                level: None,
                session_id: None,
                proposal: None,
                card: Some(card),
                ts: now_str(),
            };
            append_in(&self.partition, &entry)
                .map_err(|e| ToolFailure::message(format!("team_summary_card: {e}")))?;
            broadcast_entry(&self.notifier, &entry);
            Ok(text_result(
                format!(
                    "Team card issued (card_id: {}) with {} members. Ask the user to review and \
                     confirm on the team card. Do NOT start any team action until the user \
                     confirms — the team is created and started automatically by the server on \
                     confirmation.",
                    entry.id,
                    member_entry_ids.len()
                ),
                json!({ "entry_id": entry.id, "member_count": member_entry_ids.len() }),
            ))
        })
    }
}
