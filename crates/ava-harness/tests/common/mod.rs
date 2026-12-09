//! 集成测试共享辅助：脚本化 MockStream、事件收集器、测试工具与转换钩子。
//!
//! 经 `mod common;` 引入——每个测试 crate 各自编译一份，`allow(dead_code)` 抑制
//! 未被该测试文件使用的辅助项告警。clippy 的 test 豁免只覆盖测试入口文件，共享
//! 子模块需显式放行 unwrap（测试代码约定允许）。

#![allow(dead_code)]
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ava_harness::{
    AgentEvent, AgentMessage, AgentTool, AgentToolResult, AssistantMessage, ConvertToLlm, LlmEventStream,
    LlmRequestContext, LlmStream, LlmStreamItem, PrepareStep, PrepareTurn, StopReason, StreamDelta,
    ToolExecutionMode, ToolFailure, ToolProgressFn,
};
use ava_providers::{
    ContentBlock, InputContentBlock, InputMessage, Role, ToolCall, ToolDefinition, ToolResultContentBlock,
};
use futures_util::future::BoxFuture;
use futures_util::stream;
use tokio_util::sync::CancellationToken;

pub const MODEL: &str = "mock-model";

/// 依次返回预定批次的 step 注入源（`prepare_step` 用）；批次耗尽后返回空。
pub fn scripted_step_batches(batches: Vec<Vec<AgentMessage>>) -> PrepareStep {
    let queue = Arc::new(Mutex::new(VecDeque::from(batches)));
    Arc::new(move |_ctx| {
        let next = queue.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { next }) as BoxFuture<'static, Vec<AgentMessage>>
    })
}

/// 依次返回预定批次的轮输入源（`prepare_turn` 用）；批次耗尽后返回空。
pub fn scripted_turn_batches(batches: Vec<Vec<AgentMessage>>) -> PrepareTurn {
    let queue = Arc::new(Mutex::new(VecDeque::from(batches)));
    Arc::new(move || {
        let next = queue.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { next }) as BoxFuture<'static, Vec<AgentMessage>>
    })
}

/// 脚本化 mock：每次 `stream()` 按传入顺序弹出下一条脚本；耗尽后空流收尾
/// （runner 会防御性归一为 Error 收尾）。捕获最近一次请求与全部请求模型供断言。
pub struct MockStream {
    turns: Mutex<VecDeque<Vec<LlmStreamItem>>>,
    last_request: Mutex<Option<LlmRequestContext>>,
    request_count: Mutex<usize>,
    models: Mutex<Vec<String>>,
}

impl MockStream {
    pub fn scripted(turns: Vec<Vec<LlmStreamItem>>) -> Arc<MockStream> {
        Arc::new(Self {
            turns: Mutex::new(VecDeque::from(turns)),
            last_request: Mutex::new(None),
            request_count: Mutex::new(0),
            models: Mutex::new(Vec::new()),
        })
    }

    pub fn last_request(&self) -> Option<LlmRequestContext> {
        self.last_request.lock().unwrap().clone()
    }

    pub fn request_count(&self) -> usize {
        *self.request_count.lock().unwrap()
    }

    /// 全部请求的模型序列（listener request 改写仅本请求生效验证用）。
    pub fn request_models(&self) -> Vec<String> {
        self.models.lock().unwrap().clone()
    }
}

impl LlmStream for MockStream {
    fn stream(&self, ctx: &LlmRequestContext) -> BoxFuture<'_, LlmEventStream> {
        let next = self.turns.lock().unwrap().pop_front().unwrap_or_default();
        *self.last_request.lock().unwrap() = Some(ctx.clone());
        self.models.lock().unwrap().push(ctx.model.clone());
        *self.request_count.lock().unwrap() += 1;
        Box::pin(async move { Box::new(stream::iter(next)) as LlmEventStream })
    }
}

/// 事件收集器：返回 (sink, 事件列表)。
pub fn collector() -> (ava_harness::EventSink, Arc<Mutex<Vec<AgentEvent>>>) {
    let events: Arc<Mutex<Vec<AgentEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let events = events.clone();
        Arc::new(move |event: AgentEvent| {
            events.lock().unwrap().push(event);
        }) as ava_harness::EventSink
    };
    (sink, events)
}

/// 事件短标签，便于整体序列断言。
pub fn label(event: &AgentEvent) -> String {
    match event {
        AgentEvent::AgentStart => "agent_start".into(),
        AgentEvent::TurnStart { .. } => "turn_start".into(),
        AgentEvent::StepStart { .. } => "step_start".into(),
        AgentEvent::MessageStart { message } => format!("message_start:{}", role(message)),
        AgentEvent::MessageUpdate { .. } => "message_update".into(),
        AgentEvent::ProviderRetrying { .. } => "provider_retrying".into(),
        AgentEvent::MessageEnd { message } => format!("message_end:{}", role(message)),
        AgentEvent::ToolExecutionStart { .. } => "tool_execution_start".into(),
        AgentEvent::ToolExecutionUpdate { .. } => "tool_execution_update".into(),
        AgentEvent::ToolExecutionEnd { .. } => "tool_execution_end".into(),
        AgentEvent::StepEnd { .. } => "step_end".into(),
        AgentEvent::TurnEnd { .. } => "turn_end".into(),
        AgentEvent::AgentEnd { .. } => "agent_end".into(),
    }
}

fn role(message: &AgentMessage) -> &'static str {
    match message {
        AgentMessage::User(_) => "user",
        AgentMessage::Assistant(_) => "assistant",
        AgentMessage::ToolResult(_) => "tool_result",
        AgentMessage::Custom(_) => "custom",
        _ => "other",
    }
}

/// 提取 ToolExecutionEnd 的 tool_call_id 序列（完成序）。
pub fn tool_end_ids(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolExecutionEnd { tool_call_id, .. } => Some(tool_call_id.clone()),
            _ => None,
        })
        .collect()
}

/// 拼接 assistant 消息的文本块（断言错误/取消收尾保留部分内容用）。
pub fn text_of(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// 仅转换 User 消息的极简钩子（M1 文本轮测试用）。
pub fn pass_through() -> ConvertToLlm {
    Arc::new(|messages: &[AgentMessage]| {
        messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::User(u) => {
                    let text = u
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            InputContentBlock::Text { text } => Some(text.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Some(InputMessage::user_text(text))
                }
                _ => None,
            })
            .collect()
    })
}

/// 完整透传转换：User/Assistant/ToolResult 原样映射，Custom 过滤（工具轮测试用）。
pub fn full_convert() -> ConvertToLlm {
    Arc::new(|messages: &[AgentMessage]| {
        messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::User(u) => Some(InputMessage {
                    role: Role::User,
                    content: u
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            InputContentBlock::Text { text } => Some(InputContentBlock::Text { text: text.clone() }),
                            _ => None,
                        })
                        .collect(),
                }),
                AgentMessage::Assistant(a) => Some(InputMessage {
                    role: Role::Assistant,
                    content: a
                        .content
                        .iter()
                        .map(|b| match b {
                            ContentBlock::Text { text } => InputContentBlock::Text { text: text.clone() },
                            ContentBlock::Thinking { thinking } => {
                                InputContentBlock::Thinking { thinking: thinking.clone() }
                            }
                            ContentBlock::Image { image_url } => {
                                InputContentBlock::Image { image_url: image_url.clone() }
                            }
                            ContentBlock::ToolUse { id, name, input } => InputContentBlock::ToolUse {
                                id: id.clone(),
                                name: name.clone(),
                                input: input.clone(),
                            },
                        })
                        .collect(),
                }),
                AgentMessage::ToolResult(t) => {
                    // 压平：文本块 join 进 content，Image 块收进 images
                    // （OpenAI 线协议 tool 结果无图片位）。
                    let mut text = String::new();
                    let mut images = Vec::new();
                    for block in &t.content {
                        match block {
                            ContentBlock::Text { text: piece } => {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(piece);
                            }
                            ContentBlock::Image { image_url } => images.push(image_url.clone()),
                            _ => {}
                        }
                    }
                    Some(InputMessage {
                        role: Role::Tool,
                        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                            tool_use_id: t.tool_call_id.clone(),
                            content: text,
                            images,
                            is_error: t.is_error,
                        })],
                    })
                }
                _ => None,
            })
            .collect()
    })
}

/// assistant 消息：可选前导文本 + 工具调用块 + 指定停止原因。
pub fn assistant_message(
    text: &str,
    calls: Vec<(&'static str, &'static str, serde_json::Value)>,
    stop_reason: StopReason,
) -> AssistantMessage {
    let mut content: Vec<ContentBlock> = Vec::new();
    if !text.is_empty() {
        content.push(ContentBlock::Text { text: text.into() });
    }
    for (id, name, input) in calls {
        content.push(ContentBlock::ToolUse { id: id.into(), name: name.into(), input });
    }
    AssistantMessage { content, stop_reason, ..AssistantMessage::empty(MODEL) }
}

/// 文本轮脚本：两次文本增量 + 落定。
pub fn text_turn(text: &str) -> Vec<LlmStreamItem> {
    vec![
        LlmStreamItem::Delta(StreamDelta::Text { text: "he".into() }),
        LlmStreamItem::Delta(StreamDelta::Text { text: "llo".into() }),
        LlmStreamItem::Done(AssistantMessage::text(MODEL, text)),
    ]
}

/// 工具调用轮脚本：ToolCallStart/Input 增量 + `ToolUse` 落定（`stop_reason = ToolUse`）。
pub fn tool_turn(calls: Vec<(&'static str, &'static str, serde_json::Value)>) -> Vec<LlmStreamItem> {
    let mut items = Vec::new();
    for (index, (id, name, _)) in calls.iter().enumerate() {
        items.push(LlmStreamItem::Delta(StreamDelta::ToolCallStart {
            index,
            id: id.to_string(),
            name: name.to_string(),
        }));
        items.push(LlmStreamItem::Delta(StreamDelta::ToolCallInput { index, partial_json: "{}".into() }));
    }
    items.push(LlmStreamItem::Done(assistant_message("", calls, StopReason::ToolUse)));
    items
}

/// 可配置测试工具：记录执行完成序、可延迟、可声明顺序模式、可终止整批、
/// 可声明引入工具（added_tool_names）。
pub struct TestTool {
    name: &'static str,
    output: String,
    images: Vec<String>,
    terminate: bool,
    mode: Option<ToolExecutionMode>,
    delay_ms: u64,
    added_tool_names: Vec<String>,
    /// 执行记录（按完成顺序 push 工具名）。
    executed: Arc<Mutex<Vec<String>>>,
}

impl TestTool {
    pub fn new(name: &'static str, executed: Arc<Mutex<Vec<String>>>) -> Self {
        Self {
            name,
            output: format!("{name}-done"),
            images: Vec::new(),
            terminate: false,
            mode: None,
            delay_ms: 0,
            added_tool_names: Vec::new(),
            executed,
        }
    }

    pub fn with_terminate(mut self, terminate: bool) -> Self {
        self.terminate = terminate;
        self
    }

    pub fn with_images(mut self, images: Vec<String>) -> Self {
        self.images = images;
        self
    }

    pub fn with_mode(mut self, mode: Option<ToolExecutionMode>) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_delay_ms(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    pub fn with_added_tools(mut self, names: Vec<String>) -> Self {
        self.added_tool_names = names;
        self
    }
}

impl AgentTool for TestTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.into(),
            description: None,
            input_schema: serde_json::json!({ "type": "object" }),
        }
    }

    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        self.mode
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let delay = self.delay_ms;
        let output = self.output.clone();
        let images = self.images.clone();
        let terminate = self.terminate;
        let added = self.added_tool_names.clone();
        let executed = self.executed.clone();
        let name = call.name.clone();
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            executed.lock().unwrap().push(name);
            let mut result = AgentToolResult::text_with_images(output, images);
            result.terminate = terminate;
            result.added_tool_names = added;
            Ok(result)
        })
    }
}
