#![allow(deprecated)]
//! M6a-3 集成测试：写桥接入 mock agent loop（复合 sink = TranscriptBridge +
//! 事件收集器），断言落盘 items 结构与「SessionStore 重载 → `items_to_agent_
//! messages` 水合」对 `new_messages` 的往返一致性（设计：
//! docs/ava-server/design/ava-m6-transcript-bridge-design.md §6）。

use std::sync::{Arc, Mutex};

use ava_harness::message::{AgentMessage, AssistantMessage, StopReason};
use ava_harness::runner::run_agent_loop;
use ava_harness::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::EventSink;
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::ToolCall;
use ava_providers::types::{ContentBlock, MessageRequest, MessageResponse, ToolDefinition, Usage};
use ava_providers::{InputContentBlock, InputMessage, ModelCapabilities, Provider, RetryListener};
use ava_server::assembly::{AssemblyDeps, AssemblyInput};
use ava_server::bridges::{history, transcript::TranscriptBridge};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// 最小 Provider 桩：仅用于 router 注册解析；loop 实际走 mock LlmStream。
#[derive(Clone)]
struct FakeProvider;

#[async_trait::async_trait]
impl Provider for FakeProvider {
    async fn send_message(
        &self,
        _r: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> PResult<MessageResponse> {
        Ok(MessageResponse {
            model: "test".into(),
            content: vec![ContentBlock::Text { text: "hi".into() }],
            usage: Usage::default(),
            stop_reason: Some("end_turn".into()),
            request_id: None,
        })
    }

    async fn stream_message(
        &self,
        _r: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> PResult<EventStream> {
        Err(ApiError::MissingField("no stream".into()))
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }

    fn capabilities(&self, _model: &str) -> ModelCapabilities {
        ModelCapabilities {
            tools: true,
            vision: false,
            ..ModelCapabilities::default()
        }
    }
}

/// 回显工具桩：参数原样返回（工具轮驱动）。
struct EchoTool;

impl AgentTool for EchoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Echo".to_string(),
            description: Some("test echo tool".to_string()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        Box::pin(async move {
            Ok(AgentToolResult {
                content: vec![ContentBlock::Text {
                    text: arguments.to_string(),
                }],
                details: arguments,
                terminate: false,
                added_tool_names: Vec::new(),
            })
        })
    }
}

/// mock LlmStream：按请求序号捕获上下文并回放脚本（每轮一段）。
struct ScriptedStream {
    requests: Arc<Mutex<Vec<LlmRequestContext>>>,
    scripts: Vec<Vec<LlmStreamItem>>,
}

impl LlmStream for ScriptedStream {
    fn stream(&self, ctx: &LlmRequestContext) -> BoxFuture<'_, LlmEventStream> {
        let mut reqs = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let idx = reqs.len();
        reqs.push(ctx.clone());
        drop(reqs);
        let items = self.scripts[idx].clone();
        Box::pin(async move { Box::new(futures_util::stream::iter(items)) as LlmEventStream })
    }
}

/// 往返一致性的可比投影：忽略 model/usage/details 等展示侧字段，
/// 保留 tool_call_id / tool_name / 文本 join / is_error（设计 §6）。
#[derive(Debug, PartialEq)]
enum Proj {
    User(String),
    Assistant {
        text: String,
        thinking: String,
        tool_calls: Vec<(String, String, serde_json::Value)>,
    },
    Tool {
        tool_call_id: String,
        tool_name: String,
        text: String,
        is_error: bool,
    },
    Custom(String),
}

fn project(messages: &[AgentMessage]) -> Vec<Proj> {
    messages
        .iter()
        .map(|m| match m {
            AgentMessage::User(u) => {
                let mut text = String::new();
                for block in &u.content {
                    if let InputContentBlock::Text { text: t } = block {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(t);
                    }
                }
                Proj::User(text)
            }
            AgentMessage::Assistant(a) => {
                let mut text = String::new();
                let mut thinking = String::new();
                let mut tool_calls = Vec::new();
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
                Proj::Assistant {
                    text,
                    thinking,
                    tool_calls,
                }
            }
            AgentMessage::ToolResult(t) => {
                let mut text = String::new();
                for block in &t.content {
                    if let ContentBlock::Text { text: x } = block {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(x);
                    }
                }
                Proj::Tool {
                    tool_call_id: t.tool_call_id.clone(),
                    tool_name: t.tool_name.clone(),
                    text,
                    is_error: t.is_error,
                }
            }
            AgentMessage::Custom(c) => Proj::Custom(c.kind.clone()),
            _ => Proj::Custom("other".into()),
        })
        .collect()
}

#[tokio::test]
async fn bridge_persists_loop_and_roundtrips() {
    let ws = std::env::temp_dir().join(format!("ava_bridge_loop_ws_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_bridge_loop_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let mut router = ava_server::providers::ProviderRouter::new();
    router.register_openai_route(
        "prov-a",
        "model-a",
        "http://localhost/v1",
        Arc::new(FakeProvider),
    );
    let deps = AssemblyDeps {
        data_dir: data_dir.clone(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(&data_dir)),
        router: Arc::new(Mutex::new(router)),
        default_model: "prov-a:model-a".into(),
        mcp: Arc::new(ava_server::mcp::McpManager::new(&ws, false)),
        plugins: Arc::new(ava_server::plugins::PluginManager::new(&data_dir, &ws)),
        extra_tools: vec![Arc::new(EchoTool) as Arc<dyn ava_harness::tool::AgentTool>],
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    };
    let input = AssemblyInput {
        workspace_path: ws.clone(),
        session_id: None,
        model: Some("prov-a:model-a".into()),
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope: ava_server::assembly::AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: None,
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: ava_server::assembly::ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    };
    let mut out = ava_server::assembly::assemble(&deps, input)
        .await
        .expect("assemble");

    // 写桥会话：显式 data_dir 构造（不依赖进程环境变量）。
    let store = ava_harness::transcript::SessionStore::new(&data_dir, &ws).expect("store");
    let session = store.session(false).expect("session");
    let bridge = TranscriptBridge::new(session, /*agent_name*/ None);
    let session_id = bridge.session_id();

    // 复合 sink：写桥 + 事件收集器（AgentEvent 有 Clone）。
    let collected: Arc<Mutex<Vec<ava_harness::AgentEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let bridge_sink = bridge.sink();
    let collector = Arc::clone(&collected);
    let sink: EventSink = Arc::new(move |event| {
        collector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
        bridge_sink(event);
    });

    // mock 两轮：工具轮（ToolUse Echo）→ 文本轮收尾。
    let requests = Arc::new(Mutex::new(Vec::new()));
    out.llm = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests),
        scripts: vec![
            vec![LlmStreamItem::Done(AssistantMessage {
                content: vec![ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "Echo".into(),
                    input: serde_json::json!({"msg": "hi"}),
                }],
                stop_reason: StopReason::ToolUse,
                ..AssistantMessage::empty("model-a")
            })],
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a",
                "工具说 hi，完成",
            ))],
        ],
    });

    let cancel = CancellationToken::new();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("你好")],
        &mut out.context,
        &out.config,
        &cancel,
        out.llm.clone(),
        sink,
    )
    .await
    .expect("loop")
    .messages;

    // 循环产物：初始 prompt + assistant(ToolUse) + ToolResult + assistant 文本。
    assert_eq!(new_messages.len(), 4);

    // 复合 sink 两侧都收到事件，收尾为 AgentEnd（携带全部新增消息）。
    let events = collected
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(matches!(
        events.last(),
        Some(ava_harness::AgentEvent::AgentEnd { messages, .. }) if messages.len() == 4
    ));

    // 两次请求：工具轮（user 单条）→ 收尾轮（user + assistant + tool result 共 3 条）。
    let reqs = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].messages, vec![InputMessage::user_text("你好")]);
    assert_eq!(reqs[1].messages.len(), 3);

    // 落盘结构：user / assistant(ToolUse) / tool result / assistant / result。
    // M10 起 result item 每 run 一条，由调用方（M10 复合 sink）在 run 终态
    // 显式触发（`record_run_result`）——桥的 TurnEnd 不再落盘。
    bridge.record_run_result("completed", None, None);
    let reloaded = store.load(&session_id).expect("reload from disk");
    let types: Vec<&str> = reloaded
        .items
        .iter()
        .map(|i| i.item_type.as_str())
        .collect();
    assert_eq!(
        types,
        vec!["user", "assistant", "assistant", "assistant", "result"]
    );
    // 工具结果 parent_uuid 归位到发起调用的 assistant item。
    let assistant_uuid = reloaded.items[1].uuid.clone().expect("assistant uuid");
    assert_eq!(
        reloaded.items[2].parent_uuid.as_deref(),
        Some(assistant_uuid.as_str())
    );
    // run 终态 result：status=completed；mock usage 全零 → 无 usage 快照。
    assert_eq!(reloaded.items[4].result.as_deref(), Some("completed"));
    assert!(reloaded.items[4].context_usage.is_none());

    // 往返一致性：重载水合结果与 new_messages 投影相等。
    let history = history::items_to_agent_messages(&reloaded.items);
    assert_eq!(
        project(&new_messages),
        project(&history),
        "roundtrip mismatch"
    );

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
