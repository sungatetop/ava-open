//! M7b 集成测试：审批桥接入 mock agent loop（设计：
//! `docs/ava-server/design/ava-m7-approval-design.md` §6）。manual 模式 + write 风险
//! Echo 工具（metadata 侧表提供），三场景：
//! - A 拒绝：hook block → `is_error` 工具结果落定，assistant/toolResult 配对
//!   完整，模型在第二轮请求中收到 reason；
//! - B 批准（Once）：工具真执行，结果正常落定；
//! - C 常驻授权（pre_approved 命中）：不弹审批事件，直接执行。

// 场景 helper（run_scenario 等）非 #[test] 函数体，unwrap/expect 不受
// clippy.toml 的 allow-*-in-tests 覆盖；与既有集成测试文件同款豁免。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ava_harness::message::{AgentMessage, AssistantMessage, StopReason, ToolResultMessage};
use ava_harness::runner::run_agent_loop;
use ava_harness::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::{ApprovalOutcome, Approver, PermissionRequest, ToolMetadata};
use ava_harness::{AgentEvent, EventSink};
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::ToolCall;
use ava_providers::types::{ContentBlock, MessageRequest, MessageResponse, ToolDefinition, Usage};
use ava_providers::{ModelCapabilities, Provider, RetryListener};
use ava_server::assembly::{AssemblyDeps, AssemblyInput};
use ava_server::bridges::approval::{ApprovalBridge, ApprovalEmitter};
use ava_server::sessions::{SessionModeState, SessionPermissionEngine};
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

/// 固定决策 fake 审批器（可配置常驻授权前置命中）。
struct FakeApprover {
    outcome: ApprovalOutcome,
    pre: bool,
}

impl FakeApprover {
    fn new(outcome: ApprovalOutcome) -> Self {
        Self {
            outcome,
            pre: false,
        }
    }

    fn pre_approved(mut self) -> Self {
        self.pre = true;
        self
    }
}

#[async_trait::async_trait]
impl Approver for FakeApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        self.outcome
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        self.pre
    }
}

/// 场景产物：循环新增消息、LLM 请求快照、事件流、审批事件负载。
struct Scenario {
    new_messages: Vec<AgentMessage>,
    requests: Vec<LlmRequestContext>,
    events: Vec<AgentEvent>,
    emitted: Vec<PermissionRequest>,
}

/// 组装 + 挂审批桥 + mock 两轮（工具轮 → 文本轮），manual 模式下 Echo
/// 经侧表登记为 write 风险（需审批）。
async fn run_scenario(tag: &str, approver: FakeApprover) -> Scenario {
    let ws =
        std::env::temp_dir().join(format!("ava_approval_loop_ws_{}_{tag}", std::process::id()));
    let data_dir = std::env::temp_dir().join(format!(
        "ava_approval_loop_data_{}_{tag}",
        std::process::id()
    ));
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

    // 审批桥：判定层 manual 模式 + Echo 元数据侧表（write 风险 → 需审批）。
    let mut metadata = HashMap::new();
    metadata.insert("Echo".to_string(), ToolMetadata::write("test"));
    let emitted: Arc<Mutex<Vec<PermissionRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let emit: ApprovalEmitter = {
        let emitted = Arc::clone(&emitted);
        Arc::new(move |request: &PermissionRequest| {
            emitted
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(request.clone());
        })
    };
    let bridge = Arc::new(ApprovalBridge::new(
        SessionPermissionEngine {
            state: Arc::new(SessionModeState::new(
                ava_server::sessions::ApprovalTier::Manual,
            )),
        },
        metadata,
        Arc::new(approver),
        CancellationToken::new(),
        emit,
    ));
    out.config.hooks.before_tool_call = Some(bridge.hook());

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
                "model-a", "完成",
            ))],
        ],
    });

    let collected: Arc<Mutex<Vec<AgentEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let collected = Arc::clone(&collected);
        Arc::new(move |event| {
            collected
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event);
        })
    };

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

    let scenario = Scenario {
        new_messages,
        requests: requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        events: collected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        emitted: emitted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    };
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    scenario
}

/// 提取指定 tool_call_id 的 `ToolExecutionEnd`（场景内单工具调用，取首个）。
fn tool_end<'a>(events: &'a [AgentEvent], call_id: &str) -> (&'a AgentToolResult, bool) {
    events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                ..
            } if tool_call_id == call_id => Some((result, *is_error)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ToolExecutionEnd for {call_id}"))
}

/// 工具结果文本投影（Text 块 join）。
fn result_text(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 上下文中的 toolResult 消息（按 tool_call_id 定位）。
fn context_tool_result<'a>(messages: &'a [AgentMessage], call_id: &str) -> &'a ToolResultMessage {
    messages
        .iter()
        .find_map(|m| match m {
            AgentMessage::ToolResult(t) if t.tool_call_id == call_id => Some(t),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ToolResult message for {call_id}"))
}

#[tokio::test]
async fn deny_blocks_with_error_result_and_reason_reaches_next_request() {
    let scenario = run_scenario("deny", FakeApprover::new(ApprovalOutcome::Deny)).await;

    // 循环产物：user + assistant(ToolUse) + toolResult(error) + assistant 文本。
    assert_eq!(scenario.new_messages.len(), 4);

    // 审批事件恰好一次，负载带 tool_call_id（回填键）。
    assert_eq!(scenario.emitted.len(), 1);
    assert_eq!(scenario.emitted[0].tool_name, "Echo");
    assert_eq!(scenario.emitted[0].tool_call_id.as_deref(), Some("c1"));

    // 阻断以 is_error 工具结果落定，reason 对模型可见。
    let (result, is_error) = tool_end(&scenario.events, "c1");
    assert!(is_error);
    assert!(result_text(result).contains("denied by user"));
    assert!(context_tool_result(&scenario.new_messages, "c1").is_error);

    // 第二轮请求包含错误工具结果（assistant/toolResult 配对完整，模型收到 reason）。
    assert_eq!(scenario.requests.len(), 2);
    assert_eq!(scenario.requests[1].messages.len(), 3);
    let payload = serde_json::to_string(&scenario.requests[1].messages).expect("serialize");
    assert!(
        payload.contains("denied by user"),
        "denial reason should reach the model"
    );
}

#[tokio::test]
async fn approved_outcome_executes_tool() {
    let scenario = run_scenario("approve", FakeApprover::new(ApprovalOutcome::Once)).await;

    assert_eq!(scenario.new_messages.len(), 4);
    assert_eq!(scenario.emitted.len(), 1);

    // 工具真执行：回显内容正常落定（非错误），上下文 toolResult 同步。
    let (result, is_error) = tool_end(&scenario.events, "c1");
    assert!(!is_error);
    assert!(result_text(result).contains("msg"), "echo payload expected");
    assert!(!context_tool_result(&scenario.new_messages, "c1").is_error);
}

#[tokio::test]
async fn pre_approved_grant_skips_emit_and_executes() {
    let scenario = run_scenario(
        "grant",
        FakeApprover::new(ApprovalOutcome::Deny).pre_approved(),
    )
    .await;

    assert_eq!(scenario.new_messages.len(), 4);
    // 常驻授权命中：不弹审批事件，工具直接执行（Deny 决策不应被触达）。
    assert!(
        scenario.emitted.is_empty(),
        "pre-approved tool must not emit approval"
    );
    let (_result, is_error) = tool_end(&scenario.events, "c1");
    assert!(!is_error);
    assert!(!context_tool_result(&scenario.new_messages, "c1").is_error);
}
