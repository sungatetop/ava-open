//! 会话消息映射：输入组装（附件 → 引擎 `UserInput`）与历史回读
//! （transcript item → 前端消息 DTO）。
//!
//! 输入侧 `build_user_input` 与输出侧 `item_to_message` 为对偶映射：主会话、
//! 编排节点（`turn_host`）与子智能体 sidechain 共用同源转换，无会话状态依赖；
//! 落盘读取（`ava_harness::transcript::read_items`）由调用方完成。

use std::collections::HashMap;
use std::path::Path;

use ava_harness::transcript::{TranscriptBlock, TranscriptRole};
use ava_providers::types::{InputContentBlock, UserInput};

use super::{AttachmentInput, AttachmentMetaDto, MessageDto, NoticeDto, SubagentDto};
use crate::utils::{
    extract_tool_fields, find_tool_args, is_subagent_tool, parse_subagent_result,
    timestamp_from_uuid,
};

/// 已知斜杠命令前缀剥离（仅用于标题生成等展示派生；transcript 保留原文，
/// 对齐 dsh「logged text 单一事实源」——命令前缀落盘保留，显示层装饰 pill）。
/// 识别 `/swarm` / `/plan` / `/goal`（大小写不敏感，须独立成词）；非命令文本原样返回。
pub(super) fn strip_slash_prefix(text: &str) -> &str {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return text;
    };
    let (name, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if name.eq_ignore_ascii_case("swarm")
        || name.eq_ignore_ascii_case("plan")
        || name.eq_ignore_ascii_case("goal")
    {
        arg.trim()
    } else {
        text
    }
}

/// 组装用户输入内容块（M10d-2 拆分）：文本 + 附件——读取本地文件为 base64
/// data URL，按 MIME 类别映射为 `InputContentBlock::Image` / `File` 内容块。
pub(super) fn build_user_blocks(
    text: &str,
    attachments: &[AttachmentInput],
) -> Result<Vec<InputContentBlock>, String> {
    let mut blocks = vec![InputContentBlock::Text {
        text: text.to_string(),
    }];
    blocks.extend(build_media_blocks(attachments)?);
    Ok(blocks)
}

/// 组装纯媒体内容块（无文本块）：纯媒体消息独立成条进入上下文，文本说明
/// 由调用方经 [`media_note`] + `meta_contexts` 以独立 user 消息下发。
///
/// 图片以原件 base64 data URL 直传；文档类附件引用化（对齐 dsh）——不读取、
/// 不内联二进制，File 块仅携带 `file://<绝对路径>` 引用，供应商适配层将其
/// 渲染为「附件 + 路径」的事实性文本注记，如何读取（工具或写代码）由模型
/// 自行选择，前端只负责展示。
pub(super) fn build_media_blocks(
    attachments: &[AttachmentInput],
) -> Result<Vec<InputContentBlock>, String> {
    use base64::Engine as _;
    let mut blocks = Vec::new();
    for att in attachments {
        if att.r#type.starts_with("image/") {
            let bytes =
                std::fs::read(&att.path).map_err(|e| format!("读取附件 {} 失败: {e}", att.name))?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let data_url = format!("data:{};base64,{b64}", att.r#type);
            blocks.push(InputContentBlock::Image {
                image_url: data_url,
            });
        } else {
            blocks.push(InputContentBlock::File {
                name: att.name.clone(),
                file_data: format!("file://{}", att.path),
            });
        }
    }
    Ok(blocks)
}

/// 纯媒体消息的文本说明：按附件 MIME 类别生成（图片/语音/视频/文件），
/// 多类附件以顿号连接。微信等不支持图文混排的渠道没有实际文本可用，
/// 该说明作为独立 user 消息进入上下文。
pub(super) fn media_note(attachments: &[AttachmentInput]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut has_file = false;
    for att in attachments {
        let t = att.r#type.as_str();
        if t.starts_with("image/") {
            if !parts.contains(&"上传图片") {
                parts.push("上传图片");
            }
        } else if t.starts_with("audio/") {
            if !parts.contains(&"上传语音") {
                parts.push("上传语音");
            }
        } else if t.starts_with("video/") {
            if !parts.contains(&"上传视频") {
                parts.push("上传视频");
            }
        } else {
            has_file = true;
        }
    }
    if has_file {
        parts.push("上传文件");
    }
    parts.join("、")
}

/// 组装用户输入：无附件时返回纯文本；有附件时映射为内容块序列。
pub(super) fn build_user_input(
    text: &str,
    attachments: &[AttachmentInput],
) -> Result<UserInput, String> {
    if attachments.is_empty() {
        return Ok(UserInput::Text(text.to_string()));
    }
    Ok(UserInput::Blocks(build_user_blocks(text, attachments)?))
}

/// result 终态 item → notice DTO（错误详情 / 中断标记共用的投影形态）。
fn result_notice(
    item: &ava_harness::transcript::TranscriptItem,
    session_id: &str,
    kind: &str,
    text: String,
) -> MessageDto {
    MessageDto {
        id: item.uuid.clone().unwrap_or_default(),
        role: "notice".to_string(),
        content: text.clone(),
        timestamp: timestamp_from_uuid(item.uuid.as_deref().unwrap_or_default()),
        session_id: session_id.to_string(),
        tool_name: None,
        tool_status: None,
        tool_call_id: None,
        tool_args: None,
        model: None,
        thinking: None,
        subagent: None,
        notice: Some(NoticeDto {
            kind: kind.to_string(),
            text,
        }),
        attachments: Vec::new(),
        images: Vec::new(),
        agent_name: None,
        branch: None,
        sender: None,
        team_turn: None,
        goal_round: None,
    }
}

/// 把一条 transcript item 映射为前端 Message DTO。
///
/// `project_dir` 为该会话所在项目目录（`<data_dir>/projects/<project-dir>/`），
/// 供子智能体工具反查 sidechain transcript；主会话与 sidechain 共用此函数。
///
/// 投影契约（RFC A-7 §5 阶段 2）：`id` = `item.uuid`，与 live 事件 uuid 同源
/// （R2 生成点唯一化）——前端刷新恢复（本投影）与 WS 增量（事件携带 uuid）
/// 可按 uuid 对键去重。旧条目无 uuid 时 `id` 为空串（前端回退顺序键）。
///
/// 单一投影权威：reload（`SessionService::messages`）与 live 终态
/// （`TranscriptBridge::project_last_appended` → `message_upserted`）共用本函数，
/// live/reload 同构由构造保证。
pub(crate) fn item_to_message(
    item: &ava_harness::transcript::TranscriptItem,
    session_id: &str,
    project_dir: &Path,
    items_by_uuid: &HashMap<&str, &ava_harness::transcript::TranscriptItem>,
) -> Option<MessageDto> {
    // result item（每 run 一条终态）：错误终态映射为 error notice——Error
    // assistant 不落盘（错误进流，仅实时事件可见），恢复数据中 result 是唯一
    // 错误来源；不投影则刷新后错误轮只剩 user 消息（空 turn）。中断终态映射为
    // 「任务已手动终止」标记 notice（Aborted assistant 同样不落盘，result 是
    // 唯一终止事实源，轮尾标记行 live/reload 同源）。completed / max_turns
    // 终态不投影（实时路径已收尾，恢复无需占位）。
    if item.item_type == "result" {
        if item.result.as_deref() == Some("model_error") {
            // 错误详情随 result item 落盘（对齐 claude-code errors[]）；旧数据
            // 无 error 字段回退通用文案。
            let text = item
                .error
                .clone()
                .unwrap_or_else(|| "本轮响应失败（模型错误）".to_string());
            return Some(result_notice(item, session_id, "error", text));
        }
        if item.result.as_deref() == Some("interrupted") {
            return Some(result_notice(
                item,
                session_id,
                "interrupted",
                "任务已手动终止".into(),
            ));
        }
        return None;
    }
    let msg = item.message.as_ref()?;
    let content = msg
        .content
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::Text { text } => {
                // 跳过 "[result of X]" 归因标记文本块（tool_name 已在 Tool 分支单独提取）。
                // 若保留在正文，会破坏 JSON.parse，导致历史重载的工具结果无法像流式阶段
                // （tool_finished.result 为纯 JSON）那样触发结构化渲染。
                if text.starts_with("[result of ") && text.ends_with(']') {
                    None
                } else {
                    Some(text.clone())
                }
            }
            // 保留工具结果正文，使历史回读仍能看到工具返回内容（对齐 claude-code）。
            TranscriptBlock::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let id = item.uuid.clone().unwrap_or_default();
    let timestamp = timestamp_from_uuid(&id);
    let session_id = session_id.to_string();
    // 用户消息附件：从 transcript 的 Attachment 块还原元信息与展示源。
    let attachments = msg
        .content
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::Attachment { name, path, mime } => Some(AttachmentMetaDto {
                id: format!("{id}-{name}"),
                name: name.clone(),
                path: Some(path.clone()),
                r#type: mime.clone(),
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    match msg.role {
        TranscriptRole::User => {
            // isMeta 用户消息（mention 路由规则等内部上下文）：模型可见、前端不渲染
            // （对齐 claude-code UI 隐藏 isMeta；审计可查会话 JSONL）。
            if item.is_meta == Some(true) {
                return None;
            }
            Some(MessageDto {
                id,
                role: "user".to_string(),
                content,
                timestamp,
                session_id,
                tool_name: None,
                tool_status: None,
                tool_call_id: None,
                tool_args: None,
                model: None,
                thinking: None,
                subagent: None,
                notice: None,
                attachments,
                images: Vec::new(),
                agent_name: item.agent_name.clone(),
                branch: None,
                sender: None,
                team_turn: None,
                goal_round: msg.source.as_ref().map(|source| match source {
                    ava_harness::transcript::TranscriptSource::Goal { round, .. } => *round,
                }),
            })
        }
        TranscriptRole::Assistant => {
            // thinking 聚合带截断上限：极端长思考（数万字符/轮）会拖慢历史回读
            // 与前端渲染，超限保留尾段并标注省略（最新动向在末尾）。
            const THINKING_LIMIT: usize = 30_000;
            let mut thinking = msg
                .content
                .iter()
                .filter_map(|b| match b {
                    TranscriptBlock::Thinking { thinking } => Some(thinking.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if thinking.chars().count() > THINKING_LIMIT {
                let tail: String = thinking
                    .chars()
                    .skip(thinking.chars().count() - THINKING_LIMIT)
                    .collect();
                thinking = format!("…[前文已省略]{tail}");
            }
            Some(MessageDto {
                id,
                role: "assistant".to_string(),
                content,
                timestamp,
                session_id,
                tool_name: None,
                tool_status: None,
                tool_call_id: None,
                tool_args: None,
                model: None,
                thinking: if thinking.is_empty() {
                    None
                } else {
                    Some(thinking)
                },
                subagent: None,
                notice: None,
                attachments: Vec::new(),
                images: Vec::new(),
                agent_name: None,
                branch: None,
                sender: None,
                team_turn: None,
                goal_round: None,
            })
        }
        TranscriptRole::Tool => {
            let (tool_name, is_error, tool_use_id, images) = extract_tool_fields(&msg.content);
            // 沿 parent_uuid 链反查 ToolUse 参数，使历史回读能展示文件名等上下文。
            let tool_args = find_tool_args(
                item,
                tool_name.as_deref(),
                tool_use_id.as_deref(),
                items_by_uuid,
            );
            // 子智能体工具：从工具结果 JSON 提取 agent_id，反查 sidechain transcript。
            let subagent = build_subagent_dto(project_dir, tool_name.as_deref(), &content);
            Some(MessageDto {
                id,
                role: "tool".to_string(),
                content,
                timestamp,
                session_id,
                tool_name,
                tool_status: Some(if is_error {
                    "error".to_string()
                } else {
                    "success".to_string()
                }),
                tool_call_id: tool_use_id,
                tool_args,
                model: None,
                thinking: None,
                subagent,
                notice: None,
                attachments: Vec::new(),
                images,
                agent_name: None,
                branch: None,
                sender: None,
                team_turn: None,
                goal_round: None,
            })
        }
        TranscriptRole::Notice => Some(MessageDto {
            id,
            role: "notice".to_string(),
            content: content.clone(),
            timestamp,
            session_id,
            tool_name: None,
            tool_status: None,
            tool_call_id: None,
            tool_args: None,
            model: None,
            thinking: None,
            subagent: None,
            notice: Some(NoticeDto {
                kind: item.subtype.clone().unwrap_or_else(|| "notice".to_string()),
                text: content,
            }),
            attachments: Vec::new(),
            images: Vec::new(),
            agent_name: None,
            branch: None,
            sender: None,
            team_turn: None,
            goal_round: None,
        }),
    }
}

/// 从去重后的 transcript items 投影消息窗口（游标分页，按轮次计页）。
///
/// `before` 为游标 item uuid：从该条目起的旧方向（序列前侧）投影；`None`/空 =
/// 从末尾起收最新一页。单轮（user 消息开启，至下一条 user 前）可产生数十条投影
/// 消息（工具/notice/assistant），按消息条数分页会把一页限在一轮内且割裂轮次，
/// 故 `max_turns` 语义为**轮数**：升序返回至多 `max_turns` 个完整轮次，页边界
/// 不切割轮次（第 `max_turns+1` 轮的 user 消息及其轮内内容整体留给下一页）。
/// `has_more` = 游标方向仍有更早轮次（触及轮次上限即成立——下一页至少含截断处
/// 的 user 消息；自然扫尽则为 false，不投影尾部不会误报）。游标不存在视为非法
/// 请求（返回 Err），由路由层映射 400。
pub(super) fn project_message_window(
    items: &[ava_harness::transcript::TranscriptItem],
    session_id: &str,
    project_dir: &Path,
    items_by_uuid: &HashMap<&str, &ava_harness::transcript::TranscriptItem>,
    max_turns: usize,
    before: Option<&str>,
) -> Result<(Vec<MessageDto>, bool), String> {
    let start = match before {
        None | Some("") => items.len(),
        Some(cursor) => items
            .iter()
            .position(|it| it.uuid.as_deref() == Some(cursor))
            .ok_or_else(|| format!("分页游标不存在: {cursor}"))?,
    };
    let mut window_rev: Vec<MessageDto> = Vec::new();
    let mut turns = 0usize;
    // 最近收满轮次的截断边界（window_rev 长度，含该轮 user 消息）：触及
    // 第 max_turns+1 轮时回退到此，使页边界落在完整轮次上。
    let mut turn_boundary = 0usize;
    let mut hit_turn_limit = false;
    for item in items[..start].iter().rev() {
        let Some(msg) = item_to_message(item, session_id, project_dir, items_by_uuid) else {
            continue;
        };
        let is_user = msg.role == "user";
        if is_user {
            if turns == max_turns {
                // 第 max_turns+1 轮的 user 消息不纳入本页，已推入的该轮内容
                // （游标与该 user 之间的更早条目）一并截回下一页。
                window_rev.truncate(turn_boundary);
                hit_turn_limit = true;
                break;
            }
            turns += 1;
            turn_boundary = window_rev.len() + 1;
        }
        window_rev.push(msg);
    }
    window_rev.reverse();
    Ok((window_rev, hit_turn_limit))
}

/// 从工具结果 JSON 提取子智能体 agent_id，反查 `subagents/{agent_id}.jsonl` 组装 DTO。
///
/// sidechain 历史复用主会话 `item_to_message` 同源映射（对齐 claude-code sidechain
/// 历史回读）：工具行带 tool_status / tool_args，助手行带 thinking，用户行带附件，
/// 嵌套 spawn 递归展开（深度受引擎 spawn 限制约束）。
fn build_subagent_dto(
    project_dir: &Path,
    tool_name: Option<&str>,
    content: &str,
) -> Option<SubagentDto> {
    let tool_name = tool_name?;
    if !is_subagent_tool(tool_name) {
        return None;
    }
    // 工具结果正文形如 JSON（task/swarm 返回 `{"output":..., "agentId":...}`），
    // 可能带 `\n[result of X]` 尾部文本块，需先剥离再解析。
    let json_part = content
        .split("[result of ")
        .next()
        .unwrap_or(content)
        .trim();
    let parsed: serde_json::Value = serde_json::from_str(json_part).ok()?;
    let (agent_id, result) = parse_subagent_result(&parsed)?;
    // sidechain 目录即主会话项目目录下的 subagents/。
    let sidechain_path = project_dir
        .join("subagents")
        .join(format!("{agent_id}.jsonl"));
    let items = ava_harness::transcript::read_items(&sidechain_path).unwrap_or_default();
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let history = items
        .iter()
        .filter_map(|item| item_to_message(item, &agent_id, project_dir, &by_uuid))
        .collect::<Vec<_>>();
    Some(SubagentDto {
        agent_id,
        label: tool_name.to_string(),
        result,
        history,
    })
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
