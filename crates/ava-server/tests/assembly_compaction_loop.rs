//! M8b 集成测试：压缩策略接入 mock agent loop（设计：
//! `docs/ava-server/design/ava-m8-compaction-design.md` §6/§8 + 保留窗重构
//! `docs/ava-server/design/compaction-retention-window-refactor.md` §4.1）。场景（两段式
//! loop：段 1 普通轮建立 [user, 长回复(4KB)] 历史；段 2 注入新 user + 大工具轮）：
//! - A 自动压缩：工具结果入史后请求视图估算 ≥ 阈值 → 保留窗走查在工具组处成型
//!   （孤儿组回退，cutoff=3）→ auto 折叠 [u0, a0, u1]；请求视图 = [摘要 user,
//!   pinned user, tooluse, toolresult]，持久上下文 `all_messages` 保持全史不动；
//! - B 事件序列：Started(auto) → Finished(pre > post) → Compacted；
//! - C 手动压缩：高阈值下 loop 内不触发自动压缩，`compact_now` 建边界
//!   （source = manual），续跑请求视图折叠；
//! - D 落盘闭环：persist payload 字段完整，`from_persisted` 重建等值边界
//!   （指纹校验隐含在重建成功内）；
//! - E usage 锚点口径（R2 修复回归）：末次响应携带真实 usage（100K prompt 实测）
//!   加超大中文工具结果，锚点口径（实测 + trailing）过限触发压缩；走查在超大
//!   工具结果处成型、孤儿组回退 cutoff=3 → 折叠 [u0, a0, u1]（尾条 user pinned 回挂）；
//! - F 负收益拒绝（E2 前进判据，dsh replaceGeneration 语义）：长摘要（8KB
//!   ≈2K token）不小于被折内容（[u0, a0(4KB), u1] ≈1K token）→ auto 拒绝提交——
//!   视图不折叠、不落盘、Failed 终态 + 熔断计数。

// 场景 helper（run_auto_scenario 等）非 #[test] 函数体，unwrap/expect 不受
// clippy.toml 的 allow-*-in-tests 覆盖；与既有集成测试文件同款豁免。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use ava_harness::compaction::{
    Boundary, BoundaryKind, CompactionConfig, CompactionEmitter, CompactionEvent,
    CompactionOutcome, CompactionRequestContext, CompactionState, CompactionStrategy, Compactor,
    PersistFn, PersistedCompaction,
};
use ava_harness::message::{AgentMessage, AssistantMessage, StopReason};
use ava_harness::runner::{run_agent_loop, run_agent_loop_continue};
use ava_harness::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::EventSink;
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::ToolCall;
use ava_providers::types::{
    ContentBlock, InputContentBlock, MessageRequest, MessageResponse, ToolDefinition, Usage,
};
use ava_providers::{ModelCapabilities, Provider, RetryListener};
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

/// 回显工具桩：参数原样返回（用大参数制造超大工具结果触发压缩门控）。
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

type Events = Arc<Mutex<Vec<CompactionEvent>>>;
type Persisted = Arc<Mutex<Vec<PersistedCompaction>>>;

/// 固定摘要桩：短摘要保证 post ≪ pre（Stub 拼接输入全文会使 post 反超 pre）。
struct FixedSummarizer;

impl Compactor for FixedSummarizer {
    fn compact(
        &self,
        _messages: &[AgentMessage],
        /*ctx*/ _: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { Some("[compacted] summary".into()) })
    }
}

/// 长摘要桩：返回 8KB 摘要（≈2K token）构造「摘要反超被折内容」的负收益场景，
/// 并记录每次调用（输入长度）供调用次数断言。
struct LongSummarizer {
    calls: Mutex<Vec<usize>>,
}

impl Compactor for LongSummarizer {
    fn compact(
        &self,
        messages: &[AgentMessage],
        /*ctx*/ _: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        self.calls.lock().unwrap().push(messages.len());
        Box::pin(async { Some("s".repeat(8_000)) })
    }
}

/// 构造压缩策略：threshold_override 控制门控；窗口覆盖 20K → retain = 3_200，
/// 使 ≈4Kt 的工具轮历史能在尾部走查中成型折叠区间（默认 200K 窗 retain ≈28.8K
/// 会 exhausted 无可折）；min_fold 下调至 100 放行 ≈1Kt 折叠区间（默认 10K 拒绝）。
fn compaction_strategy(
    threshold: u32,
    events: Events,
    persisted: Persisted,
    summarizer: Arc<dyn Compactor>,
) -> Arc<CompactionStrategy> {
    let emit: CompactionEmitter = {
        let events = Arc::clone(&events);
        Arc::new(move |e: &CompactionEvent| events.lock().unwrap().push(e.clone()))
    };
    let persist: PersistFn = {
        let persisted = Arc::clone(&persisted);
        Arc::new(move |p: &PersistedCompaction| {
            persisted.lock().unwrap().push(p.clone());
            "test-uuid".to_string()
        })
    };
    let config = CompactionConfig {
        threshold_override: Some(threshold),
        window_override: Some(20_000),
        min_fold_tokens: 100,
        model: "prov-a:model-a".into(),
        ..CompactionConfig::default()
    };
    Arc::new(CompactionStrategy::new(
        config,
        summarizer,
        CancellationToken::new(),
        emit,
        persist,
        0,
        std::path::PathBuf::new(),
        None,
        ava_harness::compaction::static_resolver(),
    ))
}

/// 工具轮脚本：ToolUse Echo（大参数 4KB → 工具结果 ≈4KB，请求视图估算 ≈2K token）。
fn tool_round_script() -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: "Echo".into(),
            input: serde_json::json!({ "msg": "x".repeat(4_000) }),
        }],
        stop_reason: StopReason::ToolUse,
        ..AssistantMessage::empty("model-a")
    })]
}

/// 提取 LLM 请求消息中首个文本块。
fn first_text(msg: &ava_providers::types::InputMessage) -> String {
    msg.content
        .iter()
        .find_map(|b| match b {
            InputContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// 场景产物：最终全史、LLM 请求快照、压缩事件、落盘 payload。
struct Scenario {
    all_messages: Vec<AgentMessage>,
    requests: Vec<LlmRequestContext>,
    events: Events,
    persisted: Persisted,
}

/// 组装 + 挂压缩策略钩子 + 注入脚本 + 跑一轮 loop（脚本由调用方定制）。
async fn run_scripted_scenario(
    tag: &str,
    threshold: u32,
    scripts: Vec<Vec<LlmStreamItem>>,
) -> Scenario {
    run_scripted_scenario_with(tag, threshold, Arc::new(FixedSummarizer), scripts).await
}

/// 同上，但注入自定义摘要桩（负收益场景用 LongSummarizer）。
async fn run_scripted_scenario_with(
    tag: &str,
    threshold: u32,
    summarizer: Arc<dyn Compactor>,
    scripts: Vec<Vec<LlmStreamItem>>,
) -> Scenario {
    let ws = std::env::temp_dir().join(format!("ava_compaction_ws_{}_{tag}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_compaction_data_{}_{tag}", std::process::id()));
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

    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let persisted: Persisted = Arc::new(Mutex::new(Vec::new()));
    let strategy = compaction_strategy(
        threshold,
        Arc::clone(&events),
        Arc::clone(&persisted),
        summarizer,
    );
    out.config.hooks.transform_context = Some(strategy.hook());

    let requests = Arc::new(Mutex::new(Vec::new()));
    // 两段式脚本：段 0 为固定普通轮（user + 4KB 长回复入全史，作为段 2 被 auto
    // 折叠的主体）；段 1.. 为调用方脚本。
    let mut all_scripts = vec![vec![LlmStreamItem::Done(AssistantMessage::text(
        "model-a",
        "x".repeat(4_000),
    ))]];
    all_scripts.extend(scripts);
    out.llm = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests),
        scripts: all_scripts,
    });

    let sink: EventSink = Arc::new(|_| {});
    let cancel = CancellationToken::new();
    // 段 1：普通轮建立历史（单 user 首轮 F4 下无处可折，放行）。
    run_agent_loop(
        vec![AgentMessage::user_text("你好")],
        &mut out.context,
        &out.config,
        &cancel,
        out.llm.clone(),
        Arc::clone(&sink),
    )
    .await
    .expect("loop");
    // 段 2：注入新 user 后续跑，调用方脚本在最后一条 user 之后展开。
    out.context.messages.push(AgentMessage::user_text("继续"));
    run_agent_loop_continue(
        &mut out.context,
        &out.config,
        &cancel,
        out.llm.clone(),
        Arc::clone(&sink),
    )
    .await
    .expect("continue");

    let scenario = Scenario {
        all_messages: out.context.messages.clone(),
        requests: requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        events,
        persisted,
    };
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    scenario
}

/// 组装 + 挂压缩策略钩子 + mock 两轮（工具轮 → 文本轮）。
async fn run_auto_scenario(tag: &str, threshold: u32) -> Scenario {
    run_scripted_scenario(
        tag,
        threshold,
        vec![
            tool_round_script(),
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a", "完成",
            ))],
        ],
    )
    .await
}

/// A 自动压缩：工具结果入史后请求视图折叠为 [摘要 user, pinned user, tooluse,
/// toolresult]，全史不动。
#[tokio::test]
async fn auto_compaction_collapses_request_view_only() {
    let scenario = run_auto_scenario("auto", 1_500).await;
    assert_eq!(scenario.requests.len(), 3);
    // 请求 0（段 1）：未超限，全量视图放行（1 条 user）。
    assert_eq!(scenario.requests[0].messages.len(), 1);
    // 请求 1（段 2 工具轮前）：pre ≈1K + overhead < 1_500 未触发，全量视图放行。
    assert_eq!(
        scenario.requests[1].messages.len(),
        3,
        "未触发压缩视图保持全史"
    );
    // 请求 2（文本轮前）：工具结果入史后 pre ≈4.3K + overhead ≥ 1_500 触发 auto
    // → 保留窗走查在工具组处成型、孤儿组回退 cutoff=3 → 折叠 [u0, a0, u1]，
    // 视图 = [摘要, pinned user(u1), tooluse, toolresult]。
    assert_eq!(scenario.requests[2].messages.len(), 4);
    assert!(first_text(&scenario.requests[2].messages[0]).contains("[compacted] summary"));
    // 持久上下文全史不动：u0 + a0(4KB) + u1 + assistant(tooluse) + toolResult + assistant(text)。
    assert_eq!(scenario.all_messages.len(), 6);
}

/// E usage 锚点口径（R2 修复回归）：末次响应携带真实 usage（100K prompt 实测），
/// 工具轮回显 8K 中文字符（tooluse + 结果各 ≈10K tokens）——锚点口径
/// （100K + 100 + 10K）触发 auto 压缩。注意 helper 窗口覆盖 20K 使生效阈值
/// 钳制为 20K − 13K = 7K，全史本地估算（≈21K）同样过限：锚点与本地口径在
/// 本场景不再互斥（独立区分度由 tokens 模块单测覆盖），此处回归「锚点形态
/// 下折叠落位正确」。回显单条 ≤8192 字符避开 E1 prune-first：可裁剪尾随内容
/// 会被确定性裁剪入窗放行（dsh「prune 即 durable progress」），压缩管线不再启动。
#[tokio::test]
async fn auto_compaction_triggers_on_usage_anchor_with_cjk_trailing() {
    const THRESHOLD: u32 = 105_000;
    let mut anchor = AssistantMessage::empty("model-a");
    anchor.usage = Usage {
        input_tokens: 100_000,
        output_tokens: 100,
        cache_read: 0,
        cache_write: 0,
    };
    anchor.stop_reason = StopReason::ToolUse;
    anchor.content = vec![ContentBlock::ToolUse {
        id: "c1".into(),
        name: "Echo".into(),
        // 8K 中文字符 → tooluse 与回显结果各 ≈8K × 1.25 = 10K tokens；单条
        // ≤8192 字符避开 E1 prune-first。
        input: serde_json::json!({ "msg": "档".repeat(8_000) }),
    }];
    let scenario = run_scripted_scenario(
        "anchor",
        THRESHOLD,
        vec![
            vec![LlmStreamItem::Done(anchor)],
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a", "完成",
            ))],
        ],
    )
    .await;
    assert_eq!(scenario.requests.len(), 3);
    // 阈值常量（105K）远高于全史本地估算——锚点与本地口径的独立区分度见上
    // doc 注释（helper 窗口钳制后由 tokens 单测覆盖）。
    assert!(
        ava_harness::compaction::tokens::approx_messages_tokens(&scenario.all_messages) < THRESHOLD,
        "本地口径必须低于阈值，否则测试无区分度"
    );
    // 请求 2（工具回灌轮前）：走查在超大工具结果处成型、孤儿组回退 cutoff=3
    // → 折叠 [u0, a0, u1]（尾条 user 由 pinned 回挂）→ 视图 = [摘要, pinned u1,
    // tooluse, toolresult]。
    assert_eq!(
        scenario.requests[2].messages.len(),
        4,
        "锚点口径应触发压缩折叠视图"
    );
    assert!(first_text(&scenario.requests[2].messages[0]).contains("[compacted] summary"));
    let events = scenario.events.lock().unwrap().clone();
    assert!(events
        .iter()
        .any(|e| matches!(e, CompactionEvent::Start { source } if **source == *"auto")));
}

/// B 事件序列：Start(auto) → Summary → End{Completed}(pre > post)。
#[tokio::test]
async fn auto_compaction_event_sequence() {
    let scenario = run_auto_scenario("events", 1_500).await;
    let events = scenario.events.lock().unwrap().clone();
    assert!(matches!(&events[..],
        [CompactionEvent::Start { source },
         CompactionEvent::Summary { .. },
         CompactionEvent::End { outcome: CompactionOutcome::Completed, pre_compact_tokens, post_compact_tokens, .. }, ..]
        if **source == *"auto"
            && pre_compact_tokens > post_compact_tokens));
}

/// D 落盘闭环：payload 字段完整 + `from_persisted` 重建等值边界（指纹校验隐含其中）。
#[tokio::test]
async fn auto_compaction_persists_rebuildable_payload() {
    let scenario = run_auto_scenario("persist", 1_500).await;
    let persisted = scenario.persisted.lock().unwrap().clone();
    assert_eq!(persisted.len(), 1, "压缩成功必落盘一次");
    let payload = &persisted[0];
    // 保留窗走查 + 孤儿组回退：折叠前 3 条消息（u0 + a0(4KB) + u1），tail 指向
    // 被折叠的当前 user（pinned 语义：原文回挂视图，全史坐标归入边界前）。
    assert_eq!(payload.boundary, 3);
    assert_eq!(&*payload.source, "auto");
    assert_eq!(payload.compaction_count, 1);
    assert!(payload.pre_tokens > payload.post_tokens);
    assert!(!payload.compacted_at.is_empty());
    // 重建：指纹不符会返回 None，重建成功即证明 tail 与全史对齐。
    let state = CompactionState::from_persisted(payload, &scenario.all_messages).unwrap();
    assert_eq!(
        state.boundary(),
        Some(&Boundary {
            summary: payload.summary.clone(),
            index: 3,
            kind: BoundaryKind::Compacted,
            tail: payload.boundary_tail.clone(),
        })
    );
    // 篡改指纹 → 保守回退（None）。
    let mut tampered = payload.clone();
    tampered.boundary_tail = "wrong".into();
    assert_eq!(
        CompactionState::from_persisted(&tampered, &scenario.all_messages),
        None
    );
}

/// C 手动压缩：高阈值不触发自动压缩；compact_now 建边界（manual）后续跑视图折叠。
#[tokio::test]
async fn compact_now_sets_manual_boundary_and_collapses_next_view() {
    let ws = std::env::temp_dir().join(format!("ava_compaction_ws_{}_manual", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_compaction_data_{}_manual", std::process::id()));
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

    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let persisted: Persisted = Arc::new(Mutex::new(Vec::new()));
    // 高阈值：loop 内门控不触发，压缩只经 compact_now 手动发生。
    let strategy = compaction_strategy(
        100_000,
        Arc::clone(&events),
        Arc::clone(&persisted),
        Arc::new(FixedSummarizer),
    );
    out.config.hooks.transform_context = Some(strategy.hook());

    let requests = Arc::new(Mutex::new(Vec::new()));
    out.llm = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests),
        scripts: vec![
            tool_round_script(),
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a", "完成",
            ))],
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a",
                "继续完成",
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
        Arc::new(|_| {}),
    )
    .await
    .expect("loop")
    .messages;
    assert_eq!(new_messages.len(), 4);
    // 高阈值下两个请求均为全量视图，无落盘。
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(persisted.lock().unwrap().is_empty());

    // 手动压缩（Forced）：对全史摘要，边界移至末尾，payload source = manual。
    let summary = strategy.compact_now(&new_messages).await;
    assert_eq!(summary.as_deref(), Some("[compacted] summary"));
    let payloads = persisted.lock().unwrap().clone();
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0].boundary, 4);
    assert_eq!(&*payloads[0].source, "manual");

    // 续跑：边界生效，请求视图折叠为 [摘要 user] + [继续]。
    out.context.messages.push(AgentMessage::user_text("继续"));
    run_agent_loop_continue(
        &mut out.context,
        &out.config,
        &cancel,
        out.llm.clone(),
        Arc::new(|_| {}),
    )
    .await
    .expect("continue");
    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    assert_eq!(
        reqs[2].messages.len(),
        2,
        "手动边界后续跑视图 = 摘要 + 新消息"
    );
    assert!(first_text(&reqs[2].messages[0]).contains("[compacted] summary"));
    assert!(first_text(&reqs[2].messages[1]).contains("继续"));

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// F 负收益拒绝（E2 前进判据，dsh replaceGeneration 语义）：长摘要（8KB
/// ≈2K token）不小于被折内容（[u0, a0(4KB), u1] ≈1K token）反超——摘要不前进，
/// auto 拒绝提交：视图不折叠、不落盘、Failed 终态 + 熔断计数；拒绝后本轮
/// 终止，仅调用一次压缩器（重试节流交给熔断阈值 3 与下一轮门控）。
#[tokio::test]
async fn negative_gain_compaction_rejected() {
    let long = Arc::new(LongSummarizer {
        calls: Mutex::new(Vec::new()),
    });
    // 工具轮 + 文本轮：请求 1（视图 ≈1Kt + overhead < 1_500）未触发；工具结果
    // 入史后请求 2 超限进管线，8KB 摘要未前进 → 拒绝一次、本轮终止。
    let scenario = run_scripted_scenario_with(
        "negative",
        1_500,
        long.clone(),
        vec![
            tool_round_script(),
            vec![LlmStreamItem::Done(AssistantMessage::text(
                "model-a", "完成",
            ))],
        ],
    )
    .await;
    assert_eq!(scenario.requests.len(), 3);
    // 请求 1：未达门控，视图全量放行。
    assert_eq!(scenario.requests[1].messages.len(), 3, "未触发不折叠视图");
    assert!(
        !first_text(&scenario.requests[1].messages[0])
            .contains("continued from a previous conversation"),
        "拒绝后无摘要头进视图"
    );
    // 请求 2：进管线被拒一次即终止——摘要器仅调用一次；视图 = 全量 5 条。
    assert_eq!(
        long.calls.lock().unwrap().len(),
        1,
        "拒绝提交后本轮终止，仅调用一次压缩器"
    );
    assert_eq!(scenario.requests[2].messages.len(), 5);
    // 落盘零次（拒绝语义核心证据）。
    assert!(
        scenario.persisted.lock().unwrap().is_empty(),
        "未前进的摘要不得落盘"
    );
    // 事件：单对 Start(auto) → End{Failed}（「Start 必有终态」由 Failed 闭环，
    // 无 Summary/Completed）。
    let events = scenario.events.lock().unwrap().clone();
    assert!(matches!(&events[..],
        [CompactionEvent::Start { source: s1 },
         CompactionEvent::End { outcome: CompactionOutcome::Failed, .. }]
        if **s1 == *"auto"));
}
