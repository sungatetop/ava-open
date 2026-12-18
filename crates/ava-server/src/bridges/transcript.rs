//! 写桥：harness `AgentEvent` 流 → `ava-transcript` JSONL 落盘。
//!
//! 消息落定边界即写（`MessageEnd` / `ToolExecutionEnd` / `TurnEnd`），流式
//! 过程事件跳过（仅落定边界写，非 run 结束批量写）。血缘 uuid
//! 由桥侧生成（[`ava_harness::transcript::next_uuid`]），harness 事件契约零改动。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ava_harness::event::AgentEvent;
use ava_harness::message::{AgentMessage, StopReason};
use ava_harness::transcript::{next_uuid, Session, TranscriptContextUsage};
use ava_harness::EventSink;
use ava_providers::{ContentBlock, InputContentBlock};

use crate::sessions::messages::item_to_message;

/// 写桥状态：一个实例服务一次 harness run（M10 按会话持有）。
///
/// `tool_owners` 维护 `tool_call_id → 发起调用的 assistant item uuid` 映射：
/// harness 事件不携带 uuid，桥在 `MessageEnd(Assistant)` 落盘时生成 uuid 并
/// 登记其 ToolUse 块归属，使并行工具结果各自归位 `parent_uuid`（对齐
/// claude-code `sourceToolAssistantUUID`）。
#[derive(Clone)]
pub struct TranscriptBridge {
    session: Arc<Mutex<Session>>,
    agent_name: Option<String>,
    tool_owners: Arc<Mutex<HashMap<String, String>>>,
    /// run 首批 user item 的 meta 序列状态：值 = 待落盘的「meta + 主」user 消息数
    /// （run 启动时经 [`TranscriptBridge::begin_user_sequence`] 置为 meta 数 + 1）。
    /// MessageEnd(User) 递减：>1 为 meta 注入（`append_user_meta`），
    /// ==1 为主输入（消费 `turn_uuid`，与 `turn_start` 事件同源）。
    user_sequence_left: Arc<AtomicUsize>,
    /// run 主输入的血缘 uuid（host 生成，`turn_start` 事件与 user item 同源——
    /// RFC 事件↔transcript 同源化 §3/R2）。
    turn_uuid: Arc<Mutex<Option<String>>>,
    /// goal 续跑轮落盘槽（预留/准入栅栏）：goal 拉起的 run 在 `begin_run` 后由
    /// 宿主经 [`TranscriptBridge::begin_goal_round`] 置位（goal_id + 预留 round），
    /// 主输入 user item 落盘时消费——落盘即准入（rounds_started 由 fold 据此
    /// 派生精确 +1）。预留作废（run 未开跑/装配失败）不置槽不落盘，不跳号。
    goal_round: Arc<Mutex<Option<(String, u32)>>>,
}

impl TranscriptBridge {
    pub fn new(session: Session, agent_name: Option<String>) -> Self {
        Self {
            session: Arc::new(Mutex::new(session)),
            agent_name,
            tool_owners: Arc::new(Mutex::new(HashMap::new())),
            user_sequence_left: Arc::new(AtomicUsize::new(0)),
            turn_uuid: Arc::new(Mutex::new(None)),
            goal_round: Arc::new(Mutex::new(None)),
        }
    }

    /// 共享会话句柄形态（M10 `SessionRunHandle` 持有 `Arc<Mutex<Session>>`，
    /// 跨 run 复用同一 transcript；与 `new` 等价，仅所有权形态不同）。
    pub fn shared(session: Arc<Mutex<Session>>, agent_name: Option<String>) -> Self {
        Self {
            session,
            agent_name,
            tool_owners: Arc::new(Mutex::new(HashMap::new())),
            user_sequence_left: Arc::new(AtomicUsize::new(0)),
            turn_uuid: Arc::new(Mutex::new(None)),
            goal_round: Arc::new(Mutex::new(None)),
        }
    }

    /// 登记 run 首批 user 序列（meta 注入数 + 主输入）：决定 MessageEnd(User) 的
    /// 落盘形态（meta 标记）与主输入 uuid 来源。
    pub fn begin_user_sequence(&self, meta_count: usize, turn_uuid: String) {
        self.user_sequence_left
            .store(meta_count + 1, Ordering::SeqCst);
        *self.lock_turn_uuid() = Some(turn_uuid);
    }

    /// 登记 goal 续跑轮的预留（goal run 装配时置位）：主输入 user item 落盘时
    /// 消费，落盘带 [`ava_harness::transcript::TranscriptSource::Goal`]。
    pub fn begin_goal_round(&self, goal_id: String, round: u32) {
        *self.goal_round.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((goal_id, round));
    }

    /// 会话 id（集成测试重载会话与 M10 装配调用方使用）。
    pub fn session_id(&self) -> String {
        self.lock_session().session_id.clone()
    }

    /// 审批审计落盘：`approval/asked` / `approval/decided` notice item（对齐
    /// dsh `approval/*` 成对审计）。log-only：历史重建跳过 Notice，不进模型
    /// 上下文；前端历史回读按 notice role 展示。返回 notice item 的 uuid，
    /// 供调用方在实时广播（`SessionEvent::Notice`）与落盘间共享同一血缘 id。
    pub fn append_audit(&self, kind: &str, text: &str) -> String {
        let uuid = next_uuid();
        let _ = self.lock_session().append_notice(&uuid, kind, text);
        uuid
    }

    /// 已落盘 items 快照（M10 装配断言与集成测试用）。
    pub fn items(&self) -> Vec<ava_harness::transcript::TranscriptItem> {
        self.lock_session().items.clone()
    }

    /// 事件汇：作为 `run_agent_loop` 的 EventSink 消费方（可与事件收集器等
    /// 其它消费方经复合闭包共用）。
    pub fn sink(&self) -> EventSink {
        let bridge = self.clone();
        Arc::new(move |event| {
            bridge.record_event(&event);
        })
    }

    /// 逐事件落盘，返回本次生成的血缘 uuid（assistant / tool_result / 主输入
    /// user item；M10 复合 sink 据此让 WS 事件与落盘同源——R2 生成点契约）。
    /// 新变体加入时此处编译报错，强制显式决定落盘语义。
    pub fn record_event(&self, event: &AgentEvent) -> Option<String> {
        match event {
            AgentEvent::MessageEnd { message } => self.record_message(message),
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                ..
            } => Some(self.record_tool_result(tool_call_id, tool_name, result, *is_error)),
            // 流式过程、重试通知、run/turn/step 边界与 result 落盘
            // （`record_run_result`，run 终态由调用方显式触发）不落盘。
            AgentEvent::AgentStart
            | AgentEvent::TurnStart { .. }
            | AgentEvent::StepStart { .. }
            | AgentEvent::MessageStart { .. }
            | AgentEvent::MessageUpdate { .. }
            | AgentEvent::ProviderRetrying { .. }
            | AgentEvent::ToolExecutionStart { .. }
            | AgentEvent::ToolExecutionUpdate { .. }
            | AgentEvent::StepEnd { .. }
            | AgentEvent::TurnEnd { .. }
            | AgentEvent::AgentEnd { .. } => None,
        }
    }

    /// MessageEnd：user / assistant / custom 三类落定消息落盘。
    fn record_message(&self, message: &AgentMessage) -> Option<String> {
        match message {
            AgentMessage::User(u) => {
                let mut text = String::new();
                let mut attachments: Vec<(String, String, String)> = Vec::new();
                for block in &u.content {
                    match block {
                        InputContentBlock::Text { text: t } => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                        // 附件元信息（mime 由 data URL / 归类推断，展示侧分组用，
                        // 不影响模型上下文——设计文档 §9）。
                        InputContentBlock::Image { image_url } => {
                            let mime = data_url_mime(image_url);
                            attachments.push((
                                attachment_image_name(&mime),
                                image_url.clone(),
                                mime,
                            ));
                        }
                        InputContentBlock::File { name, file_data } => {
                            // mime 推断：data URL 从头部分析（旧会话内联形态）；
                            // file:// 引用（文档类引用化）按扩展名推断；其余回退
                            // octet-stream。展示侧卡片标签用。
                            let mime = if file_data.starts_with("file://") {
                                mime_from_ext(name)
                            } else {
                                file_data
                                    .split_once(',')
                                    .and_then(|(head, _)| head.strip_prefix("data:"))
                                    .and_then(|h| h.split(';').next())
                                    .unwrap_or("application/octet-stream")
                                    .to_string()
                            };
                            attachments.push((name.clone(), file_data.clone(), mime));
                        }
                        _ => {}
                    }
                }
                // meta 判定：消息自带标记优先（goal continuation 等引擎注入，
                // 对齐 claude-code isMeta）；首批序列计数兜底 run 启动期 meta 段。
                // 计数耗尽（==0）时回滚 fetch_sub 的 underflow，普通消息不再
                // 依赖 wrapping 巧合判定 meta。
                let seq = self.user_sequence_left.fetch_sub(1, Ordering::SeqCst);
                if seq == 0 {
                    self.user_sequence_left.store(0, Ordering::SeqCst);
                }
                let is_meta = u.meta || seq > 1;
                let uuid = if !u.meta && seq == 1 {
                    self.lock_turn_uuid().take().unwrap_or_else(next_uuid)
                } else {
                    next_uuid()
                };
                // goal 续跑轮主输入：消费预留槽（落盘即准入，round 由 fold 派生
                // 精确 +1）；普通主输入无来源标记。
                let source = if !u.meta && seq == 1 {
                    self.goal_round
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take()
                        .map(|(goal_id, round)| {
                            ava_harness::transcript::TranscriptSource::Goal { goal_id, round }
                        })
                } else {
                    None
                };
                let result = if is_meta {
                    self.lock_session().append_user_meta(&uuid, &text)
                } else {
                    self.lock_session().append_user_with_attachments(
                        &uuid,
                        &text,
                        &attachments,
                        self.agent_name.as_deref(),
                        source,
                    )
                };
                let _ = result;
                Some(uuid)
            }
            AgentMessage::Assistant(a) => {
                // Error/Aborted 落定消息不落 assistant item（失败/
                // 中断轮不留空 assistant item，reload 后不产生残缺上下文）。
                if matches!(a.stop_reason, StopReason::Error | StopReason::Aborted) {
                    return None;
                }
                let mut text = String::new();
                let mut thinking = String::new();
                let mut tool_calls: Vec<(String, String, serde_json::Value)> = Vec::new();
                for block in &a.content {
                    match block {
                        ContentBlock::Text { text: t } => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                        ContentBlock::Thinking { thinking: t } => {
                            if !thinking.is_empty() {
                                thinking.push('\n');
                            }
                            thinking.push_str(t);
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            tool_calls.push((id.clone(), name.clone(), input.clone()));
                        }
                        ContentBlock::Image { .. } => {}
                    }
                }
                let uuid = next_uuid();
                {
                    let mut owners = self.lock_owners();
                    for (id, _, _) in &tool_calls {
                        owners.insert(id.clone(), uuid.clone());
                    }
                }
                let _ = self
                    .lock_session()
                    .append_assistant(&uuid, &text, &thinking, &tool_calls);
                Some(uuid)
            }
            AgentMessage::Custom(c) => {
                // Custom → notice（kind 经 subtype 承载；payload 字符串直用，
                // 其余序列化）。
                let text = match &c.payload {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let uuid = next_uuid();
                let _ = self.lock_session().append_notice(&uuid, &c.kind, &text);
                Some(uuid)
            }
            // ToolResult 的权威落定事件是 ToolExecutionEnd（含 is_error 与
            // images），此处跳过防双写（设计文档 §4.1）。
            AgentMessage::ToolResult(_) => None,
            _ => None,
        }
    }

    /// ToolExecutionEnd：工具结果落盘，`parent_uuid` 归位到发起调用的
    /// assistant item（映射缺失回退顺序 last_uuid，对齐 ava-transcript L314）。
    /// 返回生成的血缘 uuid（`tool_finished` 事件同源）。
    fn record_tool_result(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        result: &ava_harness::AgentToolResult,
        is_error: bool,
    ) -> String {
        let mut text = String::new();
        let mut images = Vec::new();
        for block in &result.content {
            match block {
                ContentBlock::Text { text: t } => {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(t);
                }
                ContentBlock::Image { image_url } => images.push(image_url.clone()),
                _ => {}
            }
        }
        let parent = self.lock_owners().get(tool_call_id).cloned();
        let uuid = next_uuid();
        let _ = self.lock_session().append_tool_result_with_images(
            &uuid,
            tool_call_id,
            tool_name,
            text,
            images,
            is_error,
            result.added_tool_names.clone(),
            parent.as_deref(),
        );
        uuid
    }

    /// run 终态 result item（每 run 一条 result，`run_end` 事件
    /// 与落盘同源）。返回 uuid 供复合 sink 随 `run_end` 事件下发。
    /// `error` 为模型错误详情（仅 `model_error` 终态随行，随 item 落盘）。
    pub fn record_run_result(
        &self,
        status: &str,
        usage: Option<TranscriptContextUsage>,
        error: Option<&str>,
    ) -> String {
        let uuid = next_uuid();
        let _ = self
            .lock_session()
            .append_result_with_usage(&uuid, status, usage, error);
        uuid
    }

    /// 把最近一次追加的 item 投影为前端消息 DTO（`message_upserted` 载荷）。
    ///
    /// 与历史回读 `SessionService::messages` 共用同一 [`item_to_message`]——
    /// live 终态与 reload 单一投影，live/reload 同构由构造保证（装饰载荷
    /// tool_args 血缘反查 / images / attachments / agent_name 全量随行）。
    /// 投影上下文（by_uuid 索引）取追加后的全量 items；返回 None = 该 item
    /// 不投影（meta user / result 终态等，与 reload 过滤语义一致）。
    pub fn project_last_appended(&self, session_id: &str) -> Option<crate::sessions::MessageDto> {
        let session = self.lock_session();
        let item = session.items.last()?.clone();
        let project_dir = session
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = session
            .items
            .iter()
            .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
            .collect();
        item_to_message(&item, session_id, &project_dir, &by_uuid)
    }

    fn lock_session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_turn_uuid(&self) -> MutexGuard<'_, Option<String>> {
        self.turn_uuid
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_owners(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.tool_owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// 从 data URL 提取 MIME（`data:<mime>;base64,...`）；非 data URL 归 `image/png`。
fn data_url_mime(url: &str) -> String {
    url.split_once(',')
        .and_then(|(head, _)| head.strip_prefix("data:"))
        .and_then(|h| h.split(';').next())
        .unwrap_or("image/png")
        .to_string()
}

/// 按文件扩展名推断附件 MIME（file:// 引用形态无 data URL 头可解析，
/// 仅供展示侧卡片标签，不影响模型上下文）；未知扩展名回退 octet-stream。
fn mime_from_ext(name: &str) -> String {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("txt" | "md" | "markdown") => "text/plain",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// 图片附件展示名：`attachment.<mime 子类型>`。
fn attachment_image_name(mime: &str) -> String {
    let ext = match mime.split('/').nth(1) {
        Some(e) if !e.is_empty() => e,
        _ => "png",
    };
    format!("attachment.{ext}")
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
