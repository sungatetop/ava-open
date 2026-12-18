#![allow(deprecated)]
//! P0 端到端集成（工具加固阶段 2a）：发现集**跨用户轮持久**——轮 1 经
//! ToolSearch 发现 ProbeTool（经 TranscriptBridge 落盘），轮 2 重建工具面
//! （同 session_id 重新 assemble）后**直接调用** ProbeTool。
//!
//! 断言链：轮 1 内存面 added_tool_names 正确 → 轮 2 装配上下文含 ProbeTool
//! → 轮 2 请求工具数组含 ProbeTool。红点即根因定位器：红在轮 2 装配 =
//! 发现集持久化断链（transcript 不落 added_tool_names，水合为空）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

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
use ava_server::bridges::transcript::TranscriptBridge;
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

/// 非 core 探针工具（Extra 源 → Always 模式下进延迟池）。
struct ProbeTool;

impl AgentTool for ProbeTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ProbeTool".into(),
            description: Some("probe tool for discovery persistence e2e".into()),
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

fn tool_names(ctx: &LlmRequestContext) -> Vec<String> {
    ctx.tools.iter().map(|d| d.name.clone()).collect()
}

/// 跨轮 rig：同一 deps（临时目录）+ 确定性 session 文件（写桥先建），
/// 每轮独立 assemble（生产语义：每用户轮重建工具面）。
struct Rig {
    deps: AssemblyDeps,
    ws: std::path::PathBuf,
    data_dir: std::path::PathBuf,
}

async fn rig() -> Rig {
    let ws = std::env::temp_dir().join(format!("ava_disc_persist_ws_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_disc_persist_data_{}", std::process::id()));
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
    Rig { deps, ws, data_dir }
}

fn assembly_input(rig: &Rig, session_id: &str) -> AssemblyInput {
    AssemblyInput {
        workspace_path: rig.ws.clone(),
        session_id: Some(session_id.to_string()),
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
        tool_search_mode: ToolSearchMode::Always,
        exec_mode_source: None,
        shell_escalator: None,
    }
}

#[tokio::test]
async fn discovery_survives_reassembly_across_user_turns() {
    let rig = rig().await;

    // ---- 轮 1：ToolSearch 发现 ProbeTool（生产写桥接线落盘）----
    let store = ava_harness::transcript::SessionStore::new(&rig.data_dir, &rig.ws).expect("store");
    let session = store.session(false).expect("session");
    let bridge = TranscriptBridge::new(session, /*agent_name*/ None);
    let sid = bridge.session_id();

    let mut out1 = ava_server::assembly::assemble(&rig.deps, assembly_input(&rig, &sid))
        .await
        .expect("assemble turn 1");
    let requests1 = Arc::new(Mutex::new(Vec::new()));
    out1.llm = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests1),
        scripts: vec![
            // 轮 1 模型动作：ToolSearch 选择性加载 ProbeTool。
            vec![LlmStreamItem::Done(AssistantMessage {
                content: vec![ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "ToolSearch".into(),
                    input: serde_json::json!({ "query": "select:ProbeTool" }),
                }],
                stop_reason: StopReason::ToolUse,
                ..AssistantMessage::empty("model-a")
            })],
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a",
                "发现完成",
            ))],
        ],
    });
    let bridge_sink = bridge.sink();
    let sink: ava_harness::EventSink = Arc::new(move |event| bridge_sink(event));
    let cancel = CancellationToken::new();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("找探针工具")],
        &mut out1.context,
        &out1.config,
        &cancel,
        out1.llm.clone(),
        sink,
    )
    .await
    .expect("loop turn 1")
    .messages;

    let reqs1 = requests1
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(reqs1.len(), 2, "轮 1 两次请求");
    let names1 = tool_names(&reqs1[0]);
    assert!(
        names1.contains(&"ToolSearch".to_string()),
        "tools: {names1:?}"
    );
    assert!(
        !names1.contains(&"ProbeTool".to_string()),
        "轮 1 延迟化: {names1:?}"
    );

    // 内存面 seam：ToolResult 携带 added_tool_names（发现回注契约）。
    let added: Vec<Vec<String>> = new_messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(t) => Some(t.added_tool_names.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        added,
        vec![vec!["ProbeTool".to_string()]],
        "轮 1 内存面回注"
    );

    // ---- 轮 2：同 session 重建工具面（不重新发现），直接调用 ProbeTool ----
    let out2 = ava_server::assembly::assemble(&rig.deps, assembly_input(&rig, &sid))
        .await
        .expect("assemble turn 2");

    // 红点定位器：轮 2 装配上下文须含水合发现集（transcript 持久化断链时红）。
    let context_tools: Vec<String> = out2
        .context
        .tools
        .iter()
        .map(|t| t.definition().name)
        .collect();
    assert!(
        context_tools.contains(&"ProbeTool".to_string()),
        "轮 2 装配上下文应含水合发现的 ProbeTool: {context_tools:?}"
    );

    let mut out2 = out2;
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    out2.llm = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests2),
        scripts: vec![
            // 轮 2 模型动作：直接调用 ProbeTool（不经 ToolSearch）。
            vec![LlmStreamItem::Done(AssistantMessage {
                content: vec![ContentBlock::ToolUse {
                    id: "c2".into(),
                    name: "ProbeTool".into(),
                    input: serde_json::json!({ "q": "direct" }),
                }],
                stop_reason: StopReason::ToolUse,
                ..AssistantMessage::empty("model-a")
            })],
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a",
                "直调完成",
            ))],
        ],
    });
    let bridge_sink2 = bridge.sink();
    let sink2: ava_harness::EventSink = Arc::new(move |event| bridge_sink2(event));
    run_agent_loop(
        vec![AgentMessage::user_text("直接用探针")],
        &mut out2.context,
        &out2.config,
        &cancel,
        out2.llm.clone(),
        sink2,
    )
    .await
    .expect("loop turn 2");

    let reqs2 = requests2
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(reqs2.len(), 2, "轮 2 两次请求");
    let names2 = tool_names(&reqs2[0]);
    assert!(
        names2.contains(&"ProbeTool".to_string()),
        "轮 2 请求工具数组应含 ProbeTool（直调面）: {names2:?}"
    );

    let _ = std::fs::remove_dir_all(&rig.ws);
    let _ = std::fs::remove_dir_all(&rig.data_dir);
}
