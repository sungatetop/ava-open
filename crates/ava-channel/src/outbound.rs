//! 统一出站：引擎回复与主动推送收敛为 [`OutboundEvent`]，由 [`OutboundDispatcher`]
//! 按事件语义调用适配器钩子分发。
//!
//! 取代原 `send.rs` 的 [`ReplyStrategy`] 策略族（begin/update/finish 状态机）与
//! ava-server 的 `start_reply_watch` 转发状态机：流式/typing/卡片是平台差异，
//! 由适配器可选钩子承载，分发器不做任何平台判断，仅做「事件 → 钩子」映射。

use std::sync::Arc;

use crate::manager::ChannelManager;
use crate::model::{ChannelKind, OutboundMessage, RemoteAttachment};

/// 出站事件：引擎回复 / 主动推送统一经此分发。
#[derive(Debug, Clone)]
pub enum OutboundEvent {
    /// 流式增量 token。
    Delta {
        channel: ChannelKind,
        target_id: String,
        text: String,
        /// 入站源消息 id：适配器据此在用户消息上挂 typing 表情回应
        /// （飞书）；`None` 表示该来源无对应入站消息（如主动推送）。
        typing_target: Option<String>,
    },
    /// 思考流增量（display-only，不落会话内容）。
    Reasoning {
        channel: ChannelKind,
        target_id: String,
        text: String,
    },
    /// 流式结束 / 最终回复。
    Message {
        channel: ChannelKind,
        target_id: String,
        text: String,
        reply_to_message_id: Option<String>,
        attachments: Vec<RemoteAttachment>,
    },
    /// 工具执行开始反馈：有流式卡片的目标并入卡片状态行（不再发独立
    /// 文本），无卡片目标维持独立文本（存量行为）。
    ToolStarted {
        channel: ChannelKind,
        target_id: String,
        tool_name: String,
        /// 工具参数紧凑 JSON 摘要（sink 侧序列化后按字节截断 ≤300 字节，
        /// 防总线大 payload）；`None` = 无参数或序列化不可用。
        args: Option<String>,
    },
    /// 工具执行完成（完成停留语义：状态行回落为
    /// `{emoji} {tool}`，无 ✅ 标记；仅流式卡片目标消费，无卡片 no-op）。
    ToolFinished {
        channel: ChannelKind,
        target_id: String,
        tool_name: String,
    },
    /// 主动推送（`ChannelSend` 工具 / 上层调用）。
    /// Box 抑制变体间尺寸差异（OutboundMessage 较大且使用频率低）。
    Send(Box<OutboundMessage>),
    /// 一轮结束（兜底，无操作）。
    TurnEnd {
        channel: ChannelKind,
        target_id: String,
    },
}

impl OutboundEvent {
    /// 事件目标渠道。
    pub fn channel(&self) -> &ChannelKind {
        match self {
            Self::Delta { channel, .. }
            | Self::Reasoning { channel, .. }
            | Self::Message { channel, .. }
            | Self::ToolStarted { channel, .. }
            | Self::ToolFinished { channel, .. }
            | Self::TurnEnd { channel, .. } => channel,
            Self::Send(out) => &out.channel,
        }
    }
}

/// 统一出站分发器。
///
/// 逻辑从「策略状态机」退化为「事件 → 钩子映射」：
/// - [`OutboundEvent::Delta`]：typing 表情回应（有 `typing_target` 时）+
///   typing 指示 + 流式增量（适配器可选钩子，默认 no-op）；
/// - [`OutboundEvent::Reasoning`]：思考流增量 → `send_reasoning_delta`
///   （display-only，适配器可选钩子，默认 no-op）；
/// - [`OutboundEvent::Message`]：先附件后文本；文本按能力上限分块；
///   支持 `reply_to_message_id`（仅能力允许的平台走回复语义，其余降级为直接发送）；
/// - [`OutboundEvent::ToolStarted`]：优先经 `send_tool_status` 并入流式
///   卡片状态行（返回已消费即不发独立文本）；无卡片目标维持独立文本
///   反馈（存量行为，非失败兜底）；
/// - [`OutboundEvent::ToolFinished`]：同样经 `send_tool_status` 将状态行
///   回落为完成态（完成停留语义）；无卡片目标为 no-op（完成态不发独立
///   文本，与既有行为一致）；
/// - [`OutboundEvent::Send`]：复用 `Message` 的发送逻辑；
/// - [`OutboundEvent::TurnEnd`]：兜底，清理流式状态并移除 typing 表情回应
///   （**唯一移除点**：`TurnEnd` 必然到达，最终 `Message` 分支无需重复处理）。
pub struct OutboundDispatcher;

impl OutboundDispatcher {
    /// 分发出站事件到目标渠道适配器。
    pub async fn dispatch(manager: &ChannelManager, event: OutboundEvent) {
        let Some(adapter) = manager.get_adapter(event.channel()) else {
            tracing::warn!(channel = %event.channel(), "outbound skipped: adapter not registered");
            return;
        };
        match event {
            OutboundEvent::Delta {
                target_id,
                text,
                typing_target,
                ..
            } => {
                // typing 表情回应：最佳努力，失败仅记日志，不中断增量发送。
                if let Some(message_id) = typing_target.as_deref() {
                    if let Err(e) = adapter.add_typing_reaction(&target_id, message_id).await {
                        tracing::debug!(
                            channel = %adapter.channel(),
                            %e,
                            %target_id,
                            "typing reaction add failed"
                        );
                    }
                }
                let _ = adapter.send_typing(&target_id).await;
                let _ = adapter.send_delta(&target_id, &text).await;
            }
            OutboundEvent::Reasoning { target_id, text, .. } => {
                // display-only：失败仅记日志，不中断正文流。
                if let Err(e) = adapter.send_reasoning_delta(&target_id, &text).await {
                    tracing::debug!(
                        channel = %adapter.channel(),
                        %e,
                        %target_id,
                        "reasoning delta send failed"
                    );
                }
            }
            OutboundEvent::Message {
                target_id,
                text,
                reply_to_message_id,
                attachments,
                ..
            } => {
                send_message(
                    &adapter,
                    &target_id,
                    &text,
                    reply_to_message_id.as_deref(),
                    &attachments,
                )
                .await;
            }
            OutboundEvent::ToolStarted {
                target_id,
                tool_name,
                args,
                ..
            } => {
                // 有流式卡片目标：状态行并入卡片（强制刷新），不发独立文本；
                // 无卡片（未建卡/建卡失败/平台未实现）维持独立文本反馈。
                let handled = adapter
                    .send_tool_status(&target_id, &tool_name, args.as_deref())
                    .await;
                if !handled {
                    let tip = format!("⚙️ 正在执行工具「{tool_name}」…");
                    let _ = adapter.send_text(&target_id, &tip).await;
                }
            }
            OutboundEvent::ToolFinished { target_id, tool_name, .. } => {
                // 完成停留：状态行回落为 `{emoji} {tool}`；
                // 无卡片渠道 no-op（完成态不发独立文本）。
                adapter
                    .send_tool_status(&target_id, &tool_name, /*args*/ None)
                    .await;
            }
            OutboundEvent::Send(out) => {
                send_message(
                    &adapter,
                    &out.target_id,
                    &out.content,
                    out.reply_to_message_id.as_deref(),
                    &out.attachments,
                )
                .await;
            }
            OutboundEvent::TurnEnd { target_id, .. } => {
                // 兜底：清理适配器流式状态，避免残留进行中的流式卡片。
                let _ = adapter.clear_stream_state(&target_id).await;
                // typing 表情回应唯一移除点：TurnEnd 必然到达（最终 Message
                // 分支不处理移除），幂等，失败仅记日志。
                if let Err(e) = adapter.remove_typing_reaction(&target_id).await {
                    tracing::debug!(
                        channel = %adapter.channel(),
                        %e,
                        %target_id,
                        "typing reaction remove failed"
                    );
                }
            }
        }
    }
}

/// 发送最终消息：先附件后文本；文本按能力上限分块；支持回复语义（能力允许时）。
async fn send_message(
    adapter: &Arc<dyn crate::adapter::ChannelAdapter>,
    target_id: &str,
    text: &str,
    reply_to_message_id: Option<&str>,
    attachments: &[RemoteAttachment],
) {
    send_attachments(adapter.as_ref(), target_id, attachments).await;
    if text.is_empty() {
        return;
    }
    let chunk_size = adapter
        .capabilities()
        .max_text_length
        .unwrap_or(3_500)
        .clamp(1, 3_500);
    match reply_to_message_id {
        Some(ref_to) if adapter.capabilities().supports_reply => {
            for piece in split_text_chunks(text, chunk_size) {
                if let Err(e) = adapter.reply_text(ref_to, &piece).await {
                    tracing::warn!(
                        channel = %adapter.channel(),
                        %e,
                        "outbound reply failed"
                    );
                }
            }
        }
        _ => {
            for piece in split_text_chunks(text, chunk_size) {
                if let Err(e) = adapter.send_end(target_id, &piece).await {
                    tracing::warn!(
                        channel = %adapter.channel(),
                        %e,
                        "outbound send failed"
                    );
                }
            }
        }
    }
}

/// 先发送附件：平台不支持文件上传时告警跳过；单个附件失败不中断其余发送。
async fn send_attachments(
    adapter: &dyn crate::adapter::ChannelAdapter,
    target_id: &str,
    attachments: &[RemoteAttachment],
) {
    if !adapter.capabilities().supports_file_upload {
        if !attachments.is_empty() {
            tracing::warn!(
                channel = %adapter.channel(),
                "outbound attachments skipped: platform does not support file upload"
            );
        }
        return;
    }
    for att in attachments {
        let Some(path) = &att.local_path else {
            continue;
        };
        if let Err(e) = adapter.send_file(target_id, path).await {
            tracing::warn!(
                channel = %adapter.channel(),
                %e,
                path,
                "outbound attachment send failed"
            );
        }
    }
}

/// 按最大字节数分块文本：优先在换行处断开，超长行硬切（保持 UTF-8 边界）。
fn split_text_chunks(text: &str, max: usize) -> Vec<String> {
    if text.is_empty() || text.len() <= max {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.split_inclusive('\n') {
        if !cur.is_empty() && cur.len() + line.len() > max {
            out.push(std::mem::take(&mut cur));
        }
        let mut rest = line;
        while rest.len() > max {
            let mut idx = max;
            while idx > 0 && !rest.is_char_boundary(idx) {
                idx -= 1;
            }
            if idx == 0 {
                break;
            }
            out.push(rest[..idx].to_string());
            rest = &rest[idx..];
        }
        cur.push_str(rest);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
#[path = "outbound_tests.rs"]
mod tests;
