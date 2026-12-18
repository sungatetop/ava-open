//! P1c 端到端集成：发现式装配（`Always`）下 ToolSearch 发现回注直调全链路，
//! 以及 `Off` 对照（等价历史全量直出）。mock LlmStream 捕获每轮请求上下文，
//! 断言下一轮请求的工具数组含被发现工具的完整 schema（设计 §4 P1c 端到端测试）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use ava_harness::config::LoopConfig;
use ava_harness::context::AgentContext;
use ava_harness::message::{AgentMessage, AssistantMessage, StopReason};
use ava_harness::runner::run_agent_loop;
use ava_harness::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::{
    ContentBlock, MessageRequest, MessageResponse, ToolCall, ToolDefinition, Usage,
};
use ava_providers::{ModelCapabilities, Provider, RetryListener};
use ava_server::assembly::{AssemblyDeps, AssemblyInput, ToolSearchMode};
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

/// 非 core 探针工具（Extra 源 → Always 模式下进延迟池，Off 模式全量直出）。
struct ProbeTool;

impl AgentTool for ProbeTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ProbeTool".into(),
            description: Some("probe tool for deferred discovery e2e".into()),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "q": { "type": "string" } },
                "required": ["q"]
            }),
        }
    }

    fn metadata(&self) -> ava_harness::tools::ToolMetadata {
        ava_harness::tools::ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "test".into(),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        Box::pin(async move {
            Ok(AgentToolResult {
                content: vec![ContentBlock::Text {
                    text: "probe-ok".into(),
                }],
                details: serde_json::json!({ "ran": "ProbeTool" }),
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

/// 装配 rig：临时目录 + ProbeTool 注入 + 指定模式与响应脚本。
struct Rig {
    requests: Arc<Mutex<Vec<LlmRequestContext>>>,
    context: AgentContext,
    config: LoopConfig,
    llm: Arc<dyn LlmStream>,
    ws: std::path::PathBuf,
    data_dir: std::path::PathBuf,
}

async fn rig(mode: ToolSearchMode, scripts: Vec<Vec<LlmStreamItem>>) -> Rig {
    let tag = match mode {
        ToolSearchMode::Always => "always".to_string(),
        ToolSearchMode::Auto { percent } => format!("auto-{percent}"),
        ToolSearchMode::Off => "off".to_string(),
    };
    let ws = std::env::temp_dir().join(format!(
        "ava_tool_search_loop_{tag}_ws_{}",
        std::process::id()
    ));
    let data_dir = std::env::temp_dir().join(format!(
        "ava_tool_search_loop_{tag}_data_{}",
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
        extra_tools: vec![Arc::new(ProbeTool)],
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
        session_id: Some(format!("ts-loop-{tag}")),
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
        tool_search_mode: mode,
        exec_mode_source: None,
        shell_escalator: None,
    };
    let mut out = ava_server::assembly::assemble(&deps, input)
        .await
        .expect("assemble");
    let requests = Arc::new(Mutex::new(Vec::new()));
    out.llm = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests),
        scripts,
    });
    Rig {
        requests,
        context: out.context,
        config: out.config,
        llm: out.llm,
        ws,
        data_dir,
    }
}

fn tool_names(ctx: &LlmRequestContext) -> Vec<String> {
    ctx.tools.iter().map(|d| d.name.clone()).collect()
}

/// Always 全链路：轮 1 调 `ToolSearch select:ProbeTool`（ProbeTool 不在工具
/// 数组）→ 回注钩子 → 轮 2 请求工具数组含 ProbeTool 完整 schema（直调面）。
#[tokio::test]
async fn always_mode_tool_search_reinforces_probe_next_turn() {
    let mut rig = rig(
        ToolSearchMode::Always,
        vec![
            // 轮 1：调用 ToolSearch 选择性加载 ProbeTool。
            vec![LlmStreamItem::Done(AssistantMessage {
                content: vec![ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "ToolSearch".into(),
                    input: serde_json::json!({ "query": "select:ProbeTool" }),
                }],
                stop_reason: StopReason::ToolUse,
                ..AssistantMessage::empty("model-a")
            })],
            // 轮 2：文本收尾（此时 ProbeTool 已回注直调面）。
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a", "完成",
            ))],
        ],
    )
    .await;

    let (emit, mut events) = ava_harness::event_channel();
    let cancel = CancellationToken::new();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("找探针")],
        &mut rig.context,
        &rig.config,
        &cancel,
        rig.llm.clone(),
        emit.clone(),
    )
    .await
    .expect("loop")
    .messages;
    drop(emit);
    while events.recv().await.is_some() {}

    let reqs = rig
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(reqs.len(), 2, "两轮请求");

    // 轮 1：元工具下发、ProbeTool 延迟化（不在工具数组）。
    let turn1 = tool_names(&reqs[0]);
    assert!(
        turn1.contains(&"ToolSearch".to_string()),
        "tools: {turn1:?}"
    );
    assert!(
        turn1.contains(&"ExecuteDeferredTool".to_string()),
        "tools: {turn1:?}"
    );
    assert!(
        !turn1.contains(&"ProbeTool".to_string()),
        "tools: {turn1:?}"
    );

    // 轮 2：发现回注生效——ProbeTool 以完整 schema 直调。
    let probe = reqs[1]
        .tools
        .iter()
        .find(|d| d.name == "ProbeTool")
        .expect("轮 2 应含发现的 ProbeTool");
    assert_eq!(
        probe.input_schema["required"][0], "q",
        "schema: {:?}",
        probe.input_schema
    );

    // 循环产物：user + assistant(tooluse) + toolresult + assistant(final)。
    assert_eq!(new_messages.len(), 4, "messages: {new_messages:?}");

    let _ = std::fs::remove_dir_all(&rig.ws);
    let _ = std::fs::remove_dir_all(&rig.data_dir);
}

/// Off 对照：无元工具，ProbeTool 首轮即直出（等价历史全量直出行为）。
#[tokio::test]
async fn off_mode_exposes_probe_directly_without_meta_tools() {
    let mut rig = rig(
        ToolSearchMode::Off,
        vec![vec![LlmStreamItem::Done(AssistantMessage::text(
            "model-a", "完成",
        ))]],
    )
    .await;

    let (emit, mut events) = ava_harness::event_channel();
    let cancel = CancellationToken::new();
    run_agent_loop(
        vec![AgentMessage::user_text("你好")],
        &mut rig.context,
        &rig.config,
        &cancel,
        rig.llm.clone(),
        emit.clone(),
    )
    .await
    .expect("loop");
    drop(emit);
    while events.recv().await.is_some() {}

    let reqs = rig
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(reqs.len(), 1);
    let names = tool_names(&reqs[0]);
    assert!(names.contains(&"ProbeTool".to_string()), "tools: {names:?}");
    assert!(
        !names.contains(&"ToolSearch".to_string()),
        "Off 不注册元工具: {names:?}"
    );
    assert!(
        !names.contains(&"ExecuteDeferredTool".to_string()),
        "tools: {names:?}"
    );

    let _ = std::fs::remove_dir_all(&rig.ws);
    let _ = std::fs::remove_dir_all(&rig.data_dir);
}
