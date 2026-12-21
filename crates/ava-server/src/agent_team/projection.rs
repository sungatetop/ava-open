//! 团队消息投影：成员 transcript + 协调日志 → 主会话 MessageDto。
//!
//! 单一事实源（设计文档 team-single-source-of-truth §4）：成员产出的权威记录是
//! 成员会话（`members/<sessionId>.jsonl`），协调日志（`team_sessions.jsonl`）仅
//! 承载协调面事件（上帝视角输入 / 系统事件 / 团队动作）。历史回读（GET /messages）
//! 现场投影两者，不依赖任何抄录副本。

use std::collections::HashMap;
use std::path::Path;

use ava_harness::transcript::{TranscriptItem, TranscriptRole};

use crate::agent_team::model::TeamDef;
use crate::agent_team::team_session::{
    TeamSession, TeamSessionEntry, USER_MEMBER_ID, USER_MEMBER_NAME,
};
use crate::sessions::messages::item_to_message;
use crate::sessions::{MessageDto, NoticeDto, SubagentDto};

/// 团队成员 transcript + 协调日志 → 团队消息流（按时间升序合并）。
///
/// - 成员 user item 不投影（黑板输入与协调日志的 `god_input` 重复）；非 meta
///   user item 开启新一轮，后续 assistant/tool 条目归属该轮（`team_turn`）。
/// - 成员 assistant/tool 条目复用主会话 `item_to_message` 同源映射（工具行带
///   tool_status / tool_args，助手行带 thinking），并补归属字段：`sender` =
///   成员显示名、`subagent` = 成员徽标（前端按「成员 × 轮次」分组）。
/// - 协调条目：`god_input` → user 消息、`system` → notice(kind=system)、
///   `team_action` → notice(kind=team_action) 携带发起成员 `sender`、
///   `member_message` → notice(kind=team_direct_message)（sender→target 定向气泡）。
///   旧抄录 kind（member_output / tool_step）不投影——其事实源已在成员 transcript。
pub(crate) fn project_team_messages(
    team: &TeamDef,
    members_dir: &Path,
    coordinator: &TeamSession,
    project_dir: &Path,
) -> Vec<MessageDto> {
    // (排序键毫秒, 消息)：成员条目取 uuid 时间戳，协调条目取落盘 ts，合并后稳定排序。
    let mut merged: Vec<(u64, MessageDto)> = Vec::new();

    for member in &team.members {
        let Some(session_id) = member.session_id.as_deref() else {
            continue;
        };
        let path = members_dir.join(format!("{session_id}.jsonl"));
        let items = match ava_harness::transcript::read_items(&path) {
            Ok(items) => items,
            Err(e) => {
                tracing::warn!("读取成员 {} 会话失败: {e}", member.member_id);
                continue;
            }
        };
        if items.is_empty() {
            continue;
        }
        let by_uuid: HashMap<&str, &TranscriptItem> = items
            .iter()
            .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
            .collect();
        let mut turn: u64 = 0;
        for item in &items {
            let is_user = item
                .message
                .as_ref()
                .is_some_and(|m| m.role == TranscriptRole::User);
            if is_user {
                // 非 meta user item 开启新一轮；内容不投影（黑板输入与 god_input 重复）。
                if item.is_meta != Some(true) {
                    turn += 1;
                }
                continue;
            }
            let Some(mut dto) = item_to_message(item, session_id, project_dir, &by_uuid) else {
                continue;
            };
            // result 终态（error notice 等）不带成员归属，与主会话错误行保持同构。
            if item.item_type != "result" {
                dto.sender = Some(member.name.clone());
                dto.team_turn = Some(turn);
                dto.subagent = Some(SubagentDto {
                    agent_id: member.member_id.clone(),
                    label: member.name.clone(),
                    result: String::new(),
                    history: Vec::new(),
                });
            }
            merged.push((uuid_ms(item.uuid.as_deref().unwrap_or_default()), dto));
        }
    }

    let team_id = team.team_id.as_str();
    // 条目序号参与 id：同一毫秒内可能落多条协调条目（如一次工具调用连发多条
    // team_action），仅用 ts 会生成重复 id，前端 React key 冲突导致渲染错乱。
    for (idx, entry) in coordinator.entries().iter().enumerate() {
        let ts = entry.ts;
        let dto = match entry.kind.as_str() {
            "god_input" => coordinator_dto(format!("god_input-{ts}-{idx}"), "user", entry, team_id),
            "system" => {
                let mut dto =
                    coordinator_dto(format!("system-{ts}-{idx}"), "notice", entry, team_id);
                dto.notice = Some(NoticeDto {
                    kind: "system".into(),
                    text: dto.content.clone(),
                });
                dto
            }
            "team_action" => {
                let mut dto = coordinator_dto(
                    format!(
                        "team_action-{ts}-{idx}-{}",
                        entry.member_id.as_deref().unwrap_or("")
                    ),
                    "notice",
                    entry,
                    team_id,
                );
                dto.sender = entry.name.clone().or_else(|| entry.member_id.clone());
                dto.subagent = member_subagent(entry);
                dto.notice = Some(NoticeDto {
                    kind: "team_action".into(),
                    text: dto.content.clone(),
                });
                dto
            }
            // 成员交付宣告（Present 成功中继）：notice(kind=team_deliverables)，
            // content 为 JSON 载荷（files 坐标），sender 归属成员；前端渲染交付卡片。
            "team_deliverables" => {
                let mut dto = coordinator_dto(
                    format!(
                        "team_deliverables-{ts}-{idx}-{}",
                        entry.member_id.as_deref().unwrap_or("")
                    ),
                    "notice",
                    entry,
                    team_id,
                );
                dto.sender = entry.name.clone().or_else(|| entry.member_id.clone());
                dto.subagent = member_subagent(entry);
                dto.notice = Some(NoticeDto {
                    kind: "team_deliverables".into(),
                    text: dto.content.clone(),
                });
                dto
            }
            // 成员消息（TeamSendMessage）：notice(kind=team_direct_message)，
            // content 为 JSON 载荷（sender/target/正文），sender 归属发送成员；
            // 前端渲染 sender→target 双徽标定向气泡（target 缺省 = 公共消息，
            // 渲染为成员公开发言气泡），与实时广播同构。
            //
            // 人类用户消息（成员化）：sender 为用户成员身份，投影为 **user 角色**
            // 消息（与主界面对话一致的用户气泡），不再走 god_input 特殊通道。
            "member_message" => {
                if entry.member_id.as_deref() == Some(USER_MEMBER_ID) {
                    let mut dto =
                        coordinator_dto(format!("user_message-{ts}-{idx}"), "user", entry, team_id);
                    dto.sender = Some(
                        entry
                            .name
                            .clone()
                            .unwrap_or_else(|| USER_MEMBER_NAME.to_string()),
                    );
                    merged.push((ts, dto));
                    continue;
                }
                let payload = serde_json::json!({
                    "sender_id": entry.member_id,
                    "sender_name": entry.name,
                    "target_id": entry.target_id,
                    "target_name": entry.target_name,
                    "content": entry.text,
                });
                let text = payload.to_string();
                let mut dto = coordinator_dto(
                    format!(
                        "member_message-{ts}-{idx}-{}",
                        entry.member_id.as_deref().unwrap_or("")
                    ),
                    "notice",
                    entry,
                    team_id,
                );
                dto.content = text.clone();
                dto.sender = entry.name.clone().or_else(|| entry.member_id.clone());
                dto.subagent = member_subagent(entry);
                dto.team_turn = entry.turn.map(|t| t as u64);
                dto.notice = Some(NoticeDto {
                    kind: "team_direct_message".into(),
                    text,
                });
                dto
            }
            // 旧抄录 kind（member_output / tool_step）不投影：事实源在成员 transcript。
            _ => continue,
        };
        merged.push((ts, dto));
    }

    merged.sort_by_key(|(ts, _)| *ts);
    merged.into_iter().map(|(_, dto)| dto).collect()
}

/// 协调条目的成员归属徽标：`member_id` 存在时填 `subagent`，供前端按成员筛选
/// （团队消息视图的「聚焦成员」依赖该字段；`god_input`/`system` 无归属返回 `None`）。
fn member_subagent(entry: &TeamSessionEntry) -> Option<SubagentDto> {
    let member_id = entry.member_id.as_deref()?;
    Some(SubagentDto {
        agent_id: member_id.to_string(),
        label: entry.name.clone().unwrap_or_else(|| member_id.to_string()),
        result: String::new(),
        history: Vec::new(),
    })
}

/// 协调条目 DTO 基座：仅填公共字段，归属/notice 由调用点按 kind 补充。
fn coordinator_dto(id: String, role: &str, entry: &TeamSessionEntry, team_id: &str) -> MessageDto {
    MessageDto {
        id,
        role: role.to_string(),
        content: entry.text.clone(),
        timestamp: entry.ts.to_string(),
        session_id: team_id.to_string(),
        tool_name: None,
        tool_status: None,
        tool_call_id: None,
        tool_args: None,
        model: None,
        thinking: None,
        subagent: None,
        notice: None,
        attachments: Vec::new(),
        images: Vec::new(),
        agent_name: None,
        branch: None,
        sender: None,
        team_turn: None,
        goal_round: None,
    }
}

/// 从 transcript uuid（`ava-{ms}-…`）解析毫秒时间戳；不可解析回退 0（稳定排序内
/// 退化为文件顺序）。黑板重建（scheduler）与消息投影共用。
pub(crate) fn uuid_ms(uuid: &str) -> u64 {
    uuid.strip_prefix("ava-")
        .and_then(|s| s.split('-').next())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "projection_tests.rs"]
mod tests;
