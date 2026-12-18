//! `send_message_to_user` 工具（设计 §5.5 注意力预算 / D12 交互协议）：像微信发
//! 消息一样向用户发送一条消息（kind：text 文本 / file 文件 / image 图片 / video
//! 视频），并按注意力级别分级。分级语义（§5.5）：L1 静默台账素材；L2 对话流
//! 通知；L3 系统级通知；L4 升级队列（需用户裁决）。消息单一通道进入但ler 对话
//! 流（落盘 + `butler_conversation` 事件实时投递）；信箱不双写管家发言，只收
//! 聚合摘要等系统通报。
//!
//! 分级落地：L1 静默；L2/L3 经注意力预算裁决（§5.5：静默时段降级进素材池），
//! 放行的对话流回复**一律直发**、逐条实时可见——聊天语义下一问一答必须逐条
//! 到达，聚合只留给主动通知（`notification::Notifier`）；L4 升级必达直通 +
//! 升级队列入队。

use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::{next_uuid, UserPartition};
use ava_providers::{ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{text_result, truncate_title};
use crate::butler::notification::Notifier;
use crate::butler::roster::{EscalationEntry, RosterStore};
use crate::sessions::SessionService;
use crate::utils::now_str;

pub(super) struct SendMessageToUserTool {
    svc: Weak<SessionService>,
    notifier: Arc<Notifier>,
    /// butler 座位分区（P5）：对话日志、注意力状态与升级台账按该分区读写。
    partition: Arc<UserPartition>,
}

impl SendMessageToUserTool {
    pub(super) fn new(
        svc: Weak<SessionService>,
        notifier: Arc<Notifier>,
        partition: Arc<UserPartition>,
    ) -> Self {
        Self {
            svc,
            notifier,
            partition,
        }
    }

    /// 注意力预算裁决（§5.5）与路由：L1 进素材池；L2/L3 静默时段降级进素材池
    /// （降级不丢弃），其余直发对话流。裁决与素材池写入在同一读改写事务内持久化
    /// （attention.json）。会话服务不可用（degenerate 装配）时 fail-open：L2/L3
    /// 直发、L1 静默（对齐 M1 行为）。
    ///
    /// 放行路径不经 `Notifier` 聚合：对话应答逐条直达，聚合只作用于主动通知
    /// （否则窗口内第 2 条起的回复会被合并吞掉，用户看不到）。
    fn adjudicate_and_route(
        &self,
        level: &str,
        payload: Value,
        pool_line: String,
    ) -> Result<crate::butler::attention::Verdict, String> {
        if self.svc.upgrade().is_none() {
            if level != "L1" {
                self.deliver_stream(payload);
            }
            return Ok(crate::butler::attention::Verdict::Deliver);
        }
        let store = crate::butler::attention::AttentionStore::new_in(&self.partition);
        let hhmm = chrono::Local::now().format("%H:%M").to_string();
        let mut verdict = crate::butler::attention::Verdict::Deliver;
        store.mutate(|s| {
            let v = s.adjudicate(level, &hhmm);
            if let crate::butler::attention::Verdict::Pool(reason) = &v {
                s.push_pool(format!("[{level}|{reason}] {pool_line}"));
            }
            verdict = v;
            Ok(())
        })?;
        if verdict == crate::butler::attention::Verdict::Deliver {
            self.deliver_stream(payload);
        }
        Ok(verdict)
    }

    /// 对话流直发（不经聚合）：无订阅者（前端未连）属正常，降级为 debug 日志。
    fn deliver_stream(&self, payload: Value) {
        if let Err(err) = self.notifier.event_sender().send(payload) {
            tracing::debug!(error = %err, "butler_conversation 无订阅者（正常）");
        }
    }
}

impl AgentTool for SendMessageToUserTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "send_message_to_user".to_string(),
            description: Some(
                "Send a message to the user like an IM chat, graded by attention level: \
                          L1=silent (roster material only, no disturbance); L2=conversation-stream \
                          notification; L3=system-level notification (major progress/completion); \
                          L4=highest priority, enters the escalation queue and appears in the \
                          conversation stream as a highlighted card (matters needing the user's \
                          decision, e.g. approval overflow, blocked tasks)."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["text", "file", "image", "video"],
                        "description": "Message kind: text=text (default); file=local file; image=local image; \
                                        video=local video, rendered by the frontend as file card/image preview/video player"
                    },
                    "level": {
                        "type": "string",
                        "enum": ["L1", "L2", "L3", "L4"],
                        "description": "Attention level (§5.5): L1 silent / L2 conversation stream / L3 system-level / L4 escalation queue"
                    },
                    "content": {
                        "type": "string",
                        "description": "text=what to say (first-person, conversational, like human-to-human chat); \
                                        file/image/video=absolute path of a local file, sent directly like an IM \
                                        attachment — do not paste the path as a text message"
                    },
                    "session_id": {
                        "type": "string",
                        "description": "Related worker session id (optional; the user can click to jump to that session)"
                    },
                    "suggestion": {
                        "type": "string",
                        "description": "Suggested follow-up action (optional; when given, the notification center \
                                        shows a \"re-delegate\" button so the user can hand it back to you as an \
                                        instruction with one click). Fits when you judge the matter better handled \
                                        by a worker, e.g. \"refactor src/api into modules\""
                    },
                    "benefit": {
                        "type": "string",
                        "description": "Proposal benefit (optional, one sentence): why it is worth doing and what \
                                        it saves/brings. For opportunity proposals always give benefit and cost so \
                                        the user can judge at a glance whether it is worth investing"
                    },
                    "cost": {
                        "type": "string",
                        "description": "Proposal cost/impact (optional, one sentence): estimated time, token/cost \
                                        magnitude, scope of changes or risks"
                    }
                },
                "required": ["level", "content"]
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
                return Err(ToolFailure::message("send_message_to_user: cancelled"));
            }
            let args: &Value = &call.arguments;
            let level = super::arg_str(args, "level")
                .ok_or_else(|| ToolFailure::message("send_message_to_user: 'level' is required"))?;
            if !matches!(level, "L1" | "L2" | "L3" | "L4") {
                return Err(ToolFailure::message(format!(
                    "send_message_to_user: unknown level {level:?} (L1|L2|L3|L4)"
                )));
            }
            let kind = super::arg_str(args, "kind").unwrap_or("text");
            if !matches!(kind, "text" | "file" | "image" | "video") {
                return Err(ToolFailure::message(format!(
                    "send_message_to_user: unknown kind {kind:?} (text|file|image|video)"
                )));
            }
            let content = super::arg_str(args, "content")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ToolFailure::message("send_message_to_user: 'content' is required")
                })?;
            let session_id = super::arg_str(args, "session_id").unwrap_or_default();
            let suggestion = super::arg_str(args, "suggestion")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            // 提案元信息（A3-3）：收益/成本各一句话，随对话条目落盘可审计。
            let benefit = super::arg_str(args, "benefit")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let cost = super::arg_str(args, "cost")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            // 只有真的带了收益/成本才算「提案」（否则是普通通知，不落 proposal 元信息）。
            let proposal = (benefit.is_some() || cost.is_some()).then(|| {
                crate::butler::conversation::ProposalMeta {
                    benefit: benefit.clone(),
                    cost: cost.clone(),
                }
            });
            let butler_session_id = self.svc.upgrade().and_then(|svc| {
                svc.find_session_id_by_type(&self.partition, crate::butler::BUTLER_SESSION_TYPE)
            });
            let ts = now_str();

            // 通知摘要（IM 风格）：文本取全文折叠截断；文件取文件名；图片/视频用
            // 类型标签。通知中心/信箱/系统通知的一行标题均由它生成，无需模型另写。
            let summary = match kind {
                "file" => content
                    .rsplit(['/', '\\'])
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(content)
                    .to_string(),
                "image" => "[image]".to_string(),
                "video" => "[video]".to_string(),
                _ => truncate_title(content, 40),
            };

            // 对话条目（表达与执行分离）：消息即 butler 对用户的发言，落独立
            // 对话日志（用户消息由 POST /v1/butler/conversation 写入同一日志），
            // 并以 butler_conversation 事件实时投递对话流（前端按 entry.id 去重）。
            let entry = crate::butler::conversation::ConversationEntry {
                id: next_uuid(),
                role: "butler".to_string(),
                kind: kind.to_string(),
                content: content.to_string(),
                level: Some(level.to_string()),
                session_id: if session_id.is_empty() {
                    None
                } else {
                    Some(session_id.to_string())
                },
                proposal,
                card: None,
                ts: ts.clone(),
            };
            if let Err(err) = crate::butler::conversation::append_in(&self.partition, &entry) {
                tracing::warn!(error = %err, "butler 对话日志写入失败（不影响投递路由）");
            }
            let stream_event = json!({
                "type": "butler_conversation",
                "entry": serde_json::to_value(&entry).unwrap_or(Value::Null),
                "suggestion": match &suggestion { Some(s) => json!(s), None => Value::Null },
                // 提案元信息（A3-3）：前端可展示「收益/成本」，缺省不出按钮。
                "benefit": match &benefit { Some(b) => json!(b), None => Value::Null },
                "cost": match &cost { Some(c) => json!(c), None => Value::Null },
                "butler_session_id": match &butler_session_id {
                    Some(id) => json!(id),
                    None => Value::Null,
                },
            });
            match level {
                "L4" => {
                    // 升级必达（§4.6）：直通投递对话流（前端渲染强调卡），不经
                    // 聚合/预算裁决。
                    self.deliver_stream(stream_event);
                    // 升级队列入队（FR-8.2；resolved 由用户处理后的回灌链路置位）。
                    if self.svc.upgrade().is_some() {
                        let roster = RosterStore::new_in(&self.partition);
                        let entry = EscalationEntry {
                            id: next_uuid(),
                            session_id: session_id.to_string(),
                            reason_code: "butler_report".to_string(),
                            summary: if kind == "text" {
                                content.to_string()
                            } else {
                                format!("{summary}: {content}")
                            },
                            created_at: ts,
                            resolved: false,
                            nudged_count: 0,
                        };
                        let id = entry.id.clone();
                        roster
                            .mutate(|r| {
                                r.escalations.push(entry);
                                Ok(())
                            })
                            .map_err(ToolFailure::message)?;
                        tracing::info!(escalation = %id, level = %level, "butler L4 升级已入队");
                    }
                }
                // L1/L2/L3：注意力预算裁决（§5.5）——L1 静默素材池；L2/L3 静默
                // 时段降级进素材池（不丢弃，晨报汇总），其余直发对话流（逐条
                // 实时可见，不经聚合）。
                _ => {
                    // 晨报素材行：文本保全文（summary 只是截断摘要）；媒体类带路径说明。
                    let pool_line = if kind == "text" {
                        content.to_string()
                    } else {
                        format!("{summary}: {content}")
                    };
                    match self.adjudicate_and_route(level, stream_event, pool_line) {
                        Ok(decision) => {
                            tracing::debug!(level = %level, ?decision, "butler 通知经注意力预算裁决");
                        }
                        Err(err) => {
                            tracing::warn!(level = %level, error = %err, "注意力状态落盘失败")
                        }
                    }
                }
            }

            Ok(text_result(
                format!("Sent at {level}: {summary}"),
                json!({
                    "kind": kind,
                    "level": level,
                    "title": summary,
                    "session_id": if session_id.is_empty() { Value::Null } else { json!(session_id) },
                }),
            ))
        })
    }
}
