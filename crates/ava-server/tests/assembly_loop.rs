//! M5a-3 集成测试：`assembly::assemble` 产物直接喂 `run_agent_loop`（mock
//! LlmStream），断言请求上下文（model / system_prompt / tools / messages）与
//! 装配一致（设计：docs/ava-server/design/ava-m5-assembly-design.md §6.2）。

use std::sync::{Arc, Mutex};

use ava_harness::message::{AgentMessage, AssistantMessage};
use ava_harness::runner::run_agent_loop;
use ava_harness::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::{ContentBlock, MessageRequest, MessageResponse, Usage};
use ava_providers::{InputMessage, ModelCapabilities, Provider, RetryListener};
use ava_server::assembly::{AssemblyDeps, AssemblyInput};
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

/// mock LlmStream：捕获每次请求的 [`LlmRequestContext`]，回放一段脚本化响应。
struct CapturingStream {
    requests: Arc<Mutex<Vec<LlmRequestContext>>>,
    script: Vec<LlmStreamItem>,
}

impl LlmStream for CapturingStream {
    fn stream(&self, ctx: &LlmRequestContext) -> BoxFuture<'_, LlmEventStream> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(ctx.clone());
        let items = self.script.clone();
        Box::pin(async move { Box::new(futures_util::stream::iter(items)) as LlmEventStream })
    }
}

#[tokio::test]
async fn assembled_output_drives_agent_loop() {
    let ws = std::env::temp_dir().join(format!("ava_assembly_loop_ws_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_assembly_loop_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    // Windows TEMP 可能解析为 8.3 短路径（如 RUNNER~1）；装配层以 canonical
    // 长路径注入 system_prompt，断言须对齐同一形态（剥离 verbatim 前缀）。
    let ws = std::path::PathBuf::from(ava_harness::transcript::strip_verbatim_prefix(
        &std::fs::canonicalize(&ws).unwrap().to_string_lossy(),
    ));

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
        extra_tools: Vec::new(),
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
        session_id: Some("it".into()),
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

    // 注入 mock 流：捕获请求上下文，回放单文本轮。
    let requests = Arc::new(Mutex::new(Vec::new()));
    out.llm = Arc::new(CapturingStream {
        requests: Arc::clone(&requests),
        script: vec![LlmStreamItem::Done(AssistantMessage::text(
            "model-a",
            "你好，来自 mock",
        ))],
    });

    let (emit, mut events) = ava_harness::event_channel();
    let cancel = CancellationToken::new();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("你好")],
        &mut out.context,
        &out.config,
        &cancel,
        out.llm.clone(),
        emit.clone(),
    )
    .await
    .expect("loop")
    .messages;

    // 循环产物：初始 user prompt + assistant 回复共 2 条（prompts 亦计入
    // new_messages，对齐 runner 的 announce_and_push 语义）。
    assert_eq!(new_messages.len(), 2);
    assert!(
        matches!(
            &new_messages[0],
            AgentMessage::User(u)
                if u.content == vec![ava_providers::InputContentBlock::Text { text: "你好".into() }]
        ),
        "first message: {:?}",
        new_messages[0]
    );
    assert!(matches!(
        &new_messages[1],
        AgentMessage::Assistant(a)
            if a.content == vec![ContentBlock::Text { text: "你好，来自 mock".into() }]
    ));

    // AgentEnd 收尾且带全部新增消息。
    drop(emit);
    let mut agent_end = None;
    while let Some(event) = events.recv().await {
        if let ava_harness::AgentEvent::AgentEnd { messages, .. } = event {
            agent_end = Some(messages.len());
        }
    }
    assert_eq!(agent_end, Some(2));

    // 请求上下文断言：裸模型 / system_prompt / tools / messages 透传。
    let reqs = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(reqs.len(), 1);
    let ctx = &reqs[0];
    assert_eq!(ctx.model, "model-a");
    assert!(
        ctx.system_prompt
            .as_ref()
            .is_some_and(|s| s.contains(ws.to_string_lossy().as_ref())),
        "system_prompt: {:?}",
        ctx.system_prompt
    );
    let tool_names: Vec<String> = ctx.tools.iter().map(|d| d.name.clone()).collect();
    assert!(
        tool_names.iter().any(|n| n == "ReadFile"),
        "tools: {tool_names:?}"
    );
    assert_eq!(ctx.messages, vec![InputMessage::user_text("你好")]);

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
