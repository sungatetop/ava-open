//! 会话事件 → ACP `SessionUpdate` 桥接（P1，M10d-3 起消费 `SessionEvent`）。
//!
//! 把 server 会话 run 的事件流映射为 ACP 客户端可消费的 `SessionUpdate` 通知：
//! - `SessionEvent::AssistantDelta` → `AgentMessageChunk`
//! - `SessionEvent::ReasoningDelta` → `AgentThoughtChunk`
//! - `SessionEvent::ToolStart` / `ToolEnd` → `ToolCall` / `ToolCallUpdate`
//! - `SessionEvent::RunEnd` → `UsageUpdate`（真实上下文占用 + 累计成本）
//! - `SessionEvent::PlanProposed` → `Plan`
//!
//! `EventBridge` 是有状态的：为每次工具调用分配稳定的 `tool_call_id`（跨
//! started/finished 保持一致），并为每条消息分配递增的 `message_id`。

use std::collections::HashMap;

use agent_client_protocol::schema::v1::{
    ContentBlock, ContentChunk, Cost, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus,
    SessionUpdate, TextContent, ToolCall, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    UsageUpdate,
};

use crate::session_run::SessionEvent;

/// 事件桥接器（持有工具调用 id 与消息 id 的分配状态）。
#[derive(Default)]
pub struct EventBridge {
    /// 调用标识（call_id 优先，缺省回退工具名）→ 稳定 tool_call_id。
    tool_ids: HashMap<String, String>,
    /// 工具调用 id 自增计数。
    next_tool_seq: u64,
    /// 消息 id 自增计数。
    next_message_seq: u64,
}

impl EventBridge {
    /// 新建桥接器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 把单个会话事件映射为若干 `SessionUpdate`（可能为空）。
    pub fn bridge(&mut self, event: &SessionEvent) -> Vec<SessionUpdate> {
        match event {
            SessionEvent::AssistantDelta { text } => {
                vec![SessionUpdate::AgentMessageChunk(self.text_chunk(text))]
            }
            SessionEvent::ReasoningDelta { text } => {
                vec![SessionUpdate::AgentThoughtChunk(self.text_chunk(text))]
            }
            SessionEvent::AssistantMessage { text, .. } => {
                // 完整消息：若增量已流式发送，此处作为最终落点（幂等，客户端可去重）。
                vec![SessionUpdate::AgentMessageChunk(self.text_chunk(text))]
            }
            SessionEvent::ToolStart { call_id, name, .. } => {
                let id = self.tool_id(call_id, name);
                let call = ToolCall::new(id, name.clone()).status(ToolCallStatus::InProgress);
                vec![SessionUpdate::ToolCall(call)]
            }
            SessionEvent::ToolEnd {
                call_id,
                name,
                is_error,
                ..
            } => {
                let id = self.tool_id(call_id, name);
                let status = if *is_error {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                };
                let update = ToolCallUpdate::new(id, ToolCallUpdateFields::new().status(status));
                vec![SessionUpdate::ToolCallUpdate(update)]
            }
            SessionEvent::RunEnd { usage, context, .. } => {
                // 真实用量：上下文占用快照优先（used/size 口径），缺省回退 run
                // 累计 input+output；成本随 run_end 累计值下发（USD）。
                let used = context
                    .as_ref()
                    .map(|c| c.used_tokens as u64)
                    .unwrap_or(usage.input_tokens + usage.output_tokens);
                let size = context.as_ref().map_or(0, |c| c.max_tokens as u64);
                let update = UsageUpdate::new(used, size).cost(Cost::new(usage.cost_usd, "USD"));
                vec![SessionUpdate::UsageUpdate(update)]
            }
            SessionEvent::PlanProposed { plan } => {
                let entry = PlanEntry::new(
                    plan.clone(),
                    PlanEntryPriority::Medium,
                    PlanEntryStatus::Pending,
                );
                vec![SessionUpdate::Plan(Plan::new(vec![entry]))]
            }
            // 投影消息（message_upserted）：ACP 侧增量 + 终态事件已覆盖，
            // 全量投影为桌面端 live/reload 单一投影载荷，不映射。
            // 投影快照（messages_state）：WS 订阅即发的对齐帧，ACP 会话无此语义。
            // 其余事件（TurnStart / turn_end / step_end / tool_progress /
            // UsageUpdated 与审批 / 提问 / 压缩 / 任务 / 子代理等）不映射为会话
            // 更新：审批经 DelegatingApprover 走 requestPermission 请求通道；ACP
            // 协议无 plan/question 回填方法（unattended 降级）。
            _ => Vec::new(),
        }
    }

    /// 构造一个文本 `ContentChunk`（带递增 message_id）。
    fn text_chunk(&mut self, text: &str) -> ContentChunk {
        self.next_message_seq += 1;
        ContentChunk::new(ContentBlock::Text(TextContent::new(text.to_string())))
    }

    /// 取（或分配）某次工具调用的稳定 `tool_call_id`（call_id 优先，缺省回退
    /// 工具名——旧契约无 call_id 的消费方仍按名配对）。
    fn tool_id(&mut self, call_id: &str, name: &str) -> String {
        let key = if call_id.is_empty() { name } else { call_id };
        if let Some(id) = self.tool_ids.get(key) {
            return id.clone();
        }
        self.next_tool_seq += 1;
        let id = format!("tool-{name}-{}", self.next_tool_seq);
        self.tool_ids.insert(key.to_string(), id.clone());
        id
    }
}
