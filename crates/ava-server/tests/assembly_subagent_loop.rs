#![allow(deprecated)]
//! M9b/M9c 集成测试：编排工具接入主装配 + 子代理事件契约 + steering/follow-up
//! 注入（设计：`docs/ava-server/modules/subagent/ava-m9-subagent-design.md` §6）。场景：
//! - A 单委派全链路：主 LLM 工具轮 SpawnAgent → 子 run（mock 子 LLM 直注）→
//!   父收 ToolResult（顶层 `{output, agentId}`）；
//! - B 事件序列：Started → Progress（label = agent_type）→ Done 1:1 契约
//!   （Started/Done 由主 run 事件流合成，Progress 经宿主进度桥）；
//! - C 并行双委派：同一批次两次 SpawnAgent（不同 agent_key → 并行），两个独立 agent_id；
//! - D plan 门禁：父 plan 模式激活时子代理写工具被拦截（fail-closed），子 run 继续；
//! - E sidechain 落盘：`<data_dir>/projects/<dir>/subagents/{agent_id}.jsonl`；
//! - F 后台退出通知：预排队 `<task-notification>` follow-up 在停止点消费续跑；
//! - G steering 插话：run 进行中入队 → 轮末 poll 捕获 → 下一请求注入；
//! - H/I/J 身份复用（`subagent-compaction-history-reuse-design.md`）：
//!   H fresh→resume 两段委派水合历史；I resume 恢复超阈值压缩边界；
//!   J 同身份并行委派在身份锁上排队串行。

// 场景 helper（run_delegation 等）非 #[test] 函数体，unwrap/expect 不受
// clippy.toml 的 allow-*-in-tests 覆盖；与既有集成测试文件同款豁免。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ava_harness::agents::TaskRegistry;
use ava_harness::message::{AgentMessage, AssistantMessage, StopReason};
use ava_harness::runner::run_agent_loop;
use ava_harness::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use ava_harness::EventSink;
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::{ContentBlock, MessageRequest, MessageResponse, Usage};
use ava_providers::{InputContentBlock, ModelCapabilities, Provider, RetryListener};
use ava_server::assembly::{AssemblyDeps, AssemblyInput};
use ava_server::bridges::subagent::{emit_subagent_started, SubagentEmitter};
use ava_server::session_run::SessionEvent;
use ava_server::steering::SteeringQueue;
use ava_server::subagent::SubagentWiring;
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

/// mock LlmStream：按请求序号捕获上下文并回放脚本（每轮一段）。
/// 主 run 与子 run 各持独立实例（并行子代理共享实例时按请求序号分派）。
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

/// 文本轮脚本。
fn text_round(text: &str) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage::text("model-a", text))]
}

/// 工具轮脚本（单工具调用）。
fn tool_round(name: &str, id: &str, input: serde_json::Value) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        }],
        stop_reason: StopReason::ToolUse,
        ..AssistantMessage::empty("model-a")
    })]
}

/// 工具轮脚本（两个工具调用，同批并行——并行委派的新语义形态）。
#[allow(clippy::too_many_arguments)]
fn tool_round2(
    name1: &str,
    id1: &str,
    input1: serde_json::Value,
    name2: &str,
    id2: &str,
    input2: serde_json::Value,
) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage {
        content: vec![
            ContentBlock::ToolUse {
                id: id1.into(),
                name: name1.into(),
                input: input1,
            },
            ContentBlock::ToolUse {
                id: id2.into(),
                name: name2.into(),
                input: input2,
            },
        ],
        stop_reason: StopReason::ToolUse,
        ..AssistantMessage::empty("model-a")
    })]
}

/// 提取 ToolResult 消息的首个文本块。
fn tool_result_text(msg: &AgentMessage) -> String {
    match msg {
        AgentMessage::ToolResult(r) => r
            .content
            .iter()
            .find_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// 场景产物：装配依赖 + 落盘目录 + 子代理事件收集。
struct Fixture {
    deps: AssemblyDeps,
    ws: PathBuf,
    data_dir: PathBuf,
    store_dir: PathBuf,
}

async fn fixture(tag: &str) -> Fixture {
    let ws = std::env::temp_dir().join(format!("ava_subagent_ws_{}_{tag}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_subagent_data_{}_{tag}", std::process::id()));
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
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    };
    let store_dir = ava_harness::transcript::SessionStore::new(&data_dir, &ws)
        .unwrap()
        .store_dir;
    Fixture {
        deps,
        ws,
        data_dir,
        store_dir,
    }
}

fn cleanup(fx: &Fixture) {
    let _ = std::fs::remove_dir_all(&fx.ws);
    let _ = std::fs::remove_dir_all(&fx.data_dir);
}

/// 子代理事件收集器（wiring.emitter 与主 sink 合成共用同一收集缓冲）。
fn event_collector() -> (SubagentEmitter, Arc<Mutex<Vec<SessionEvent>>>) {
    let events: Arc<Mutex<Vec<SessionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let emit: SubagentEmitter = Arc::new(move |e: &SessionEvent| {
        sink.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(e.clone());
    });
    (emit, events)
}

/// 主 sink：AgentEvent → 子代理事件合成（M10 生产 runner 的接线形态）：
/// Started 由 ToolExecutionStart 边界识别合成；完成/任务事件由工具结果
/// presentation 声明派发（sink 通用机制的测试面最小复刻）。
fn subagent_sink(emit: &SubagentEmitter) -> EventSink {
    let emitter = Arc::clone(emit);
    Arc::new(move |event: ava_harness::AgentEvent| {
        if let ava_harness::AgentEvent::ToolExecutionStart { tool_name, .. } = &event {
            emit_subagent_started(tool_name, &emitter);
        }
        if let ava_harness::AgentEvent::ToolExecutionEnd { result, .. } = &event {
            if let Some(raw) = result.details.get("presentation") {
                if let Ok(declarations) =
                    serde_json::from_value::<Vec<ava_harness::tool::ToolPresentation>>(raw.clone())
                {
                    for declaration in declarations {
                        match declaration {
                            ava_harness::tool::ToolPresentation::SubagentDone {
                                label,
                                result,
                                agent_id,
                            } => {
                                emitter(&SessionEvent::SubagentDone {
                                    label,
                                    result,
                                    agent_id,
                                });
                            }
                            ava_harness::tool::ToolPresentation::TaskCreated { task_id, kind } => {
                                emitter(&SessionEvent::TaskCreated { task_id, kind });
                            }
                            ava_harness::tool::ToolPresentation::TaskEnd {
                                task_id,
                                outcome,
                                error,
                            } => {
                                emitter(&SessionEvent::TaskEnd {
                                    task_id,
                                    outcome,
                                    error,
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    })
}

/// 委派场景产物。
struct Delegation {
    new_messages: Vec<AgentMessage>,
    events: Arc<Mutex<Vec<SessionEvent>>>,
    /// 子 LLM 请求上下文（跨 run 水合/串行化断言面）。
    child_requests: Arc<Mutex<Vec<LlmRequestContext>>>,
    fx: Fixture,
}

/// 组装一次带子代理 wiring 的装配（子 LLM 流注入；主脚本流由调用方覆盖）。
async fn assemble_subagent(
    fx: &Fixture,
    emit: &SubagentEmitter,
    child: Arc<ScriptedStream>,
    plan_active: bool,
) -> ava_server::assembly::AssemblyOutput {
    let plan_gate: Option<ava_server::subagent::PlanGateProbe> = if plan_active {
        Some(Arc::new(|| true))
    } else {
        None
    };
    let wiring = SubagentWiring {
        emitter: Arc::clone(emit),
        parent_approval: None,
        plan_gate,
        task_registry: Arc::new(TaskRegistry::new()),
        expert_store: None,
        llm: Some(child),
        team_tools_enabled: false,
        worktree_manager: None,
    };
    let input = AssemblyInput {
        workspace_path: fx.ws.clone(),
        session_id: Some("sess-1".into()),
        model: Some("prov-a:model-a".into()),
        reasoning_effort: None,
        agent_prompt: None,
        subagent: Some(wiring),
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
    ava_server::assembly::assemble(&fx.deps, input)
        .await
        .expect("assemble")
}

/// 驱动一次主 run 委派场景：SpawnAgent 工具轮 → 子 run（mock 子 LLM）→ 文本收尾。
/// `plan_active` 控制父会话 plan 门禁探针；`child_scripts` 注入子 LLM；
/// `spawn_input` 为 SpawnAgent 工具调用入参（拍平单任务）。
async fn run_delegation(
    tag: &str,
    plan_active: bool,
    child_scripts: Vec<Vec<LlmStreamItem>>,
    spawn_input: serde_json::Value,
) -> Delegation {
    run_with_scripts(
        tag,
        plan_active,
        child_scripts,
        vec![
            tool_round("SpawnAgent", "t1", spawn_input),
            text_round("完成"),
        ],
    )
    .await
}

/// 自定义主 run 脚本的委派场景（并行双 SpawnAgent 等多轮形态）。
async fn run_with_scripts(
    tag: &str,
    plan_active: bool,
    child_scripts: Vec<Vec<LlmStreamItem>>,
    main_scripts: Vec<Vec<LlmStreamItem>>,
) -> Delegation {
    let fx = fixture(tag).await;
    let (emit, events) = event_collector();
    let child_requests = Arc::new(Mutex::new(Vec::new()));
    let child = Arc::new(ScriptedStream {
        requests: Arc::clone(&child_requests),
        scripts: child_scripts,
    });
    let mut out = assemble_subagent(&fx, &emit, child, plan_active).await;

    out.llm = Arc::new(ScriptedStream {
        requests: Arc::new(Mutex::new(Vec::new())),
        scripts: main_scripts,
    });

    // 主 sink：AgentEvent → 子代理事件合成（M10 生产 runner 的接线形态）。
    let sink: EventSink = subagent_sink(&emit);
    let cancel = CancellationToken::new();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("发起委派")],
        &mut out.context,
        &out.config,
        &cancel,
        out.llm.clone(),
        sink,
    )
    .await
    .expect("loop")
    .messages;
    Delegation {
        new_messages,
        events,
        child_requests,
        fx,
    }
}

/// sidechain 目录内的 jsonl 文件集合（文件名有序）。
fn sidechain_files(fx: &Fixture) -> Vec<PathBuf> {
    let dir = fx.store_dir.join("subagents");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    files
}

/// A 单委派全链路：SpawnAgent 工具轮 → 子 run → 父收 ToolResult；Done 提取 output 正文。
#[tokio::test]
async fn single_delegation_full_loop() {
    let delegation = run_delegation(
        "single",
        false,
        vec![text_round("子代理报告内容")],
        serde_json::json!({"prompt": "梳理要点", "subagentType": "general-purpose"}),
    )
    .await;

    // 父收 ToolResult：[user, assistant(tooluse), toolResult, assistant(text)]。
    assert_eq!(delegation.new_messages.len(), 4);
    let tool_text = tool_result_text(&delegation.new_messages[2]);
    assert!(
        tool_text.contains("子代理报告内容"),
        "tool result: {tool_text}"
    );
    assert!(tool_text.contains("agentId"), "tool result: {tool_text}");

    // Done 事件取 output 正文（而非 JSON 全文）。
    let got = delegation.events.lock().unwrap().clone();
    assert!(
        matches!(&got[got.len() - 1],
            SessionEvent::SubagentDone { label, result, .. }
            if label == "SpawnAgent" && result == "子代理报告内容"),
        "events: {got:?}"
    );
    cleanup(&delegation.fx);
}

/// B 事件序列：Started 居首、Done 收尾、Progress 居中且贯穿 agent_id。
#[tokio::test]
async fn event_sequence_started_progress_done() {
    let delegation = run_delegation(
        "events",
        false,
        vec![text_round("子代理报告内容")],
        serde_json::json!({"prompt": "梳理要点", "subagentType": "general-purpose"}),
    )
    .await;
    let got = delegation.events.lock().unwrap().clone();
    assert!(
        matches!(&got[0], SessionEvent::SubagentStarted { label } if label == "SpawnAgent"),
        "events: {got:?}"
    );
    assert!(
        matches!(&got[got.len() - 1], SessionEvent::SubagentDone { .. }),
        "events: {got:?}"
    );
    // 中间全为 Progress，且最终进度带齐契约字段（label = agent_type，thought = 输出）。
    assert!(
        got[1..got.len() - 1]
            .iter()
            .all(|e| matches!(e, SessionEvent::SubagentProgress { .. })),
        "events: {got:?}"
    );
    assert!(
        got.iter().any(|e| matches!(e,
            SessionEvent::SubagentProgress { label, agent_id, thought, tool_count, .. }
            if label == "general-purpose" && !agent_id.is_empty()
                && thought.contains("子代理报告内容")
                && *tool_count == 0)),
        "events: {got:?}"
    );
    cleanup(&delegation.fx);
}

/// C 并行双委派：同一批次两次 SpawnAgent（不同 agent_key → 不同身份命名空间），
/// 并行执行、两个独立 agent_id、输出齐全（R2.2：身份键区分 named sidechain）。
#[tokio::test]
async fn parallel_delegation_two_agent_ids() {
    let delegation = run_with_scripts(
        "parallel",
        false,
        vec![text_round("报告A"), text_round("报告B")],
        vec![
            tool_round2(
                "SpawnAgent",
                "t1",
                serde_json::json!({"prompt": "任务A", "agent_key": "alpha"}),
                "SpawnAgent",
                "t2",
                serde_json::json!({"prompt": "任务B", "agent_key": "beta"}),
            ),
            text_round("完成"),
        ],
    )
    .await;

    // 两个工具调用各收一条 ToolResult，两条合计覆盖两份报告（子请求序与结果序无绑定）。
    let tool_text1 = tool_result_text(&delegation.new_messages[2]);
    let tool_text2 = tool_result_text(&delegation.new_messages[3]);
    assert!(
        (tool_text1.contains("报告A") || tool_text2.contains("报告A")),
        "tool results: {tool_text1} | {tool_text2}"
    );
    assert!(
        (tool_text1.contains("报告B") || tool_text2.contains("报告B")),
        "tool results: {tool_text1} | {tool_text2}"
    );

    let got = delegation.events.lock().unwrap().clone();
    // 每次调用各一次 Started / Done；进度事件贯穿两个不同 agent_id。
    assert_eq!(
        got.iter()
            .filter(|e| matches!(e, SessionEvent::SubagentStarted { .. }))
            .count(),
        2,
        "events: {got:?}"
    );
    assert_eq!(
        got.iter()
            .filter(|e| matches!(e, SessionEvent::SubagentDone { .. }))
            .count(),
        2,
        "events: {got:?}"
    );
    let agent_ids: HashSet<String> = got
        .iter()
        .filter_map(|e| match e {
            SessionEvent::SubagentProgress { agent_id, .. } => Some(agent_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        agent_ids.len(),
        2,
        "并行委派应有两个独立 agent_id，events: {got:?}"
    );
    cleanup(&delegation.fx);
}

/// C2 键less 同类型并行 = fresh 隔离：同批次两次 SpawnAgent 均不带 agent_key 且
/// subagentType 为内置通用类型（general-purpose）——不落身份键（内置类型不作
/// 身份，见 host.rs 身份解析），各得独立 fresh sidechain（agent_id 互异、互不
/// 命名复用），上下文互不污染。并行委派同一类型多实例是主用例，禁止共享
/// named sidechain（历史上曾因 identity 默认落 agent_type 导致 sidechain 串档）。
#[tokio::test]
async fn keyless_same_type_parallel_delegation_fresh_ids() {
    let delegation = run_with_scripts(
        "parallel-fresh",
        false,
        vec![text_round("报告A"), text_round("报告B")],
        vec![
            tool_round2(
                "SpawnAgent",
                "t1",
                serde_json::json!({"prompt": "任务A"}),
                "SpawnAgent",
                "t2",
                serde_json::json!({"prompt": "任务B"}),
            ),
            text_round("完成"),
        ],
    )
    .await;

    let got = delegation.events.lock().unwrap().clone();
    assert_eq!(
        got.iter()
            .filter(|e| matches!(e, SessionEvent::SubagentStarted { .. }))
            .count(),
        2
    );
    assert_eq!(
        got.iter()
            .filter(|e| matches!(e, SessionEvent::SubagentDone { .. }))
            .count(),
        2
    );
    let agent_ids: HashSet<String> = got
        .iter()
        .filter_map(|e| match e {
            SessionEvent::SubagentProgress { agent_id, .. } => Some(agent_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        agent_ids.len(),
        2,
        "键less 同类型并行应有两个独立 fresh agent_id，events: {got:?}"
    );
    assert!(
        agent_ids.iter().all(|id| !id.starts_with("named-")),
        "fresh sidechain 不落身份命名空间: {agent_ids:?}"
    );

    // 两个独立 sidechain 文件（各自 fresh session id），互不累积对方内容。
    let files = sidechain_files(&delegation.fx);
    assert_eq!(files.len(), 2, "files: {files:?}");
    let raw_all = files
        .iter()
        .map(|f| std::fs::read_to_string(f).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        raw_all.contains("任务A") && raw_all.contains("任务B"),
        "raw_all: {raw_all}"
    );
    for f in &files {
        let raw = std::fs::read_to_string(f).unwrap();
        assert!(
            raw.contains("任务A") ^ raw.contains("任务B"),
            "单文件只含自己的任务: {} | {raw}",
            f.file_name().unwrap().to_string_lossy()
        );
    }

    // 子请求上下文互不污染：各含自己的任务（fresh 不水合对方内容）。
    let reqs = delegation.child_requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "两个 run 各一次子请求");
    let texts = reqs
        .iter()
        .map(|r| msg_texts(r).join("|"))
        .collect::<Vec<_>>()
        .join(" || ");
    assert!(
        texts.contains("任务A") && texts.contains("任务B"),
        "texts: {texts}"
    );
    cleanup(&delegation.fx);
}

/// D plan 门禁：父 plan 模式激活时子代理写工具被拦截（fail-closed），子 run 继续收尾。
#[tokio::test]
async fn plan_gate_blocks_child_write_tool() {
    let delegation = run_delegation(
        "plan-gate",
        true,
        vec![
            tool_round(
                "WriteFile",
                "w1",
                serde_json::json!({"path": "x.txt", "content": "hi"}),
            ),
            text_round("已跳过写入"),
        ],
        serde_json::json!({"prompt": "写文件", "subagentType": "worker"}),
    )
    .await;

    // 子 run 未因阻断中断：最终输出成为 Done 的 result 正文。
    let got = delegation.events.lock().unwrap().clone();
    assert!(
        matches!(&got[got.len() - 1],
            SessionEvent::SubagentDone { label, result, .. }
            if label == "SpawnAgent" && result == "已跳过写入"),
        "events: {got:?}"
    );

    // E sidechain 落盘：阻断原因写进 sidechain transcript（jsonl 原文断言）。
    let files = sidechain_files(&delegation.fx);
    assert_eq!(files.len(), 1, "sidechain files: {files:?}");
    let raw = std::fs::read_to_string(&files[0]).unwrap();
    assert!(raw.contains("写文件"), "sidechain: {raw}");
    assert!(
        raw.contains("plan 模式下子代理仅限只读工具"),
        "sidechain: {raw}"
    );
    assert!(raw.contains("已跳过写入"), "sidechain: {raw}");
    cleanup(&delegation.fx);
}

/// E sidechain 落盘：常规委派建档于 `subagents/` 子目录，内容含 prompt 与输出。
#[tokio::test]
async fn sidechain_transcript_persisted() {
    let delegation = run_delegation(
        "sidechain",
        false,
        vec![text_round("子代理报告内容")],
        serde_json::json!({"prompt": "梳理要点", "subagentType": "general-purpose"}),
    )
    .await;
    let files = sidechain_files(&delegation.fx);
    assert_eq!(files.len(), 1, "sidechain files: {files:?}");
    let raw = std::fs::read_to_string(&files[0]).unwrap();
    assert!(raw.contains("梳理要点"), "sidechain: {raw}");
    assert!(raw.contains("子代理报告内容"), "sidechain: {raw}");
    // agent_id = sidechain session_id：文件名（去扩展名）应出现在 ToolResult 的 agentId。
    let agent_id = files[0].file_stem().unwrap().to_string_lossy().to_string();
    let tool_text = tool_result_text(&delegation.new_messages[2]);
    assert!(
        tool_text.contains(&agent_id),
        "tool result: {tool_text}, agent_id: {agent_id}"
    );
    cleanup(&delegation.fx);
}

/// 扁平化请求上下文的全部文本（system_prompt + 各消息文本块），供注入断言。
fn context_text(ctx: &LlmRequestContext) -> String {
    let mut out = String::new();
    if let Some(sp) = &ctx.system_prompt {
        out.push_str(sp);
    }
    for msg in &ctx.messages {
        for block in &msg.content {
            if let InputContentBlock::Text { text } = block {
                out.push_str(text);
                out.push('\n');
            }
        }
    }
    out
}

/// 带副作用的包装流：首次 stream() 触发 hook（模拟 run 进行中的用户插话时机）。
struct HookedStream {
    inner: ScriptedStream,
    hook: Box<dyn Fn() + Send + Sync>,
    fired: AtomicBool,
}

impl LlmStream for HookedStream {
    fn stream(&self, ctx: &LlmRequestContext) -> BoxFuture<'_, LlmEventStream> {
        if !self.fired.swap(true, Ordering::SeqCst) {
            (self.hook)();
        }
        self.inner.stream(ctx)
    }
}

/// steering 场景产物。
struct SteeringRun {
    requests: Arc<Mutex<Vec<LlmRequestContext>>>,
    queue: Arc<SteeringQueue>,
    fx: Fixture,
}

/// steering 队列注入钩子（`seed` 预排队与 `hook` 轮中入队共用签名）。
type SteeringHook = Box<dyn Fn(&SteeringQueue) + Send + Sync>;

/// 驱动一次挂 steering 队列的主 run（无子代理装配）。`seed` 在 run 启动前执行
/// （预排队，测 follow-up 缓存语义）；`hook` 在首次请求时执行（模拟 run 进行中
/// 入队，测轮末 steering poll）。
async fn run_with_steering(
    tag: &str,
    scripts: Vec<Vec<LlmStreamItem>>,
    seed: Option<SteeringHook>,
    hook: Option<SteeringHook>,
) -> SteeringRun {
    let fx = fixture(tag).await;
    let queue = Arc::new(SteeringQueue::new());
    if let Some(seed) = &seed {
        seed(&queue);
    }
    let input = AssemblyInput {
        workspace_path: fx.ws.clone(),
        session_id: Some("sess-1".into()),
        model: Some("prov-a:model-a".into()),
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: Some(Arc::clone(&queue)),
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
    let mut out = ava_server::assembly::assemble(&fx.deps, input)
        .await
        .expect("assemble");

    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream {
        requests: Arc::clone(&requests),
        scripts,
    };
    out.llm = match hook {
        Some(hook) => {
            let queue = Arc::clone(&queue);
            Arc::new(HookedStream {
                inner: scripted,
                hook: Box::new(move || hook(&queue)),
                fired: AtomicBool::new(false),
            })
        }
        None => Arc::new(scripted),
    };

    let sink: EventSink = Arc::new(|_: ava_harness::AgentEvent| {});
    let _ = run_agent_loop(
        vec![AgentMessage::user_text("开始工作")],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .expect("loop");
    SteeringRun {
        requests,
        queue,
        fx,
    }
}

/// F 后台命令退出通知：run 进行中（首次请求时）入队 `<task-notification>` →
/// 工具步续行，下一步 preStep steering poll 捕获 → 第二个请求携带通知文本
/// （插话语义：同 turn 续步注入，不开启新轮、不触发 follow-up 续跑）。
#[tokio::test]
async fn background_exit_injected_as_steering() {
    let run = run_with_steering(
        "steer-bg",
        vec![
            tool_round("ReadFile", "r1", serde_json::json!({"path": "note.txt"})),
            text_round("处理完成"),
        ],
        None,
        Some(Box::new(|queue: &SteeringQueue| {
            queue.notify_background_exit("bg-1", "cargo build", Some(0));
        })),
    )
    .await;

    let requests = run.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "插话续步：应有第二次请求");
    let first = context_text(&requests[0]);
    let second = context_text(&requests[1]);
    assert!(
        !first.contains("<task-notification>"),
        "requests[0]: {first}"
    );
    assert!(
        second.contains("<task-notification>") && second.contains("#bg-1"),
        "requests[1]: {second}"
    );
    // 返回即出队：run 结束后双队列均应排空（通知走 steering，follow-up 为空）。
    assert!(run.queue.take_steering().is_empty(), "通知应已被 run 消费");
    assert!(
        run.queue.take_follow_up().is_empty(),
        "通知不应进入 follow-up 通道"
    );
    cleanup(&run.fx);
}

/// G steering 插话：run 进行中（首次请求时）入队 → 轮末 poll 捕获 →
/// 第二个请求携带插话文本（首个请求不含）。
#[tokio::test]
async fn steering_interjection_injected_mid_run() {
    let run = run_with_steering(
        "steer-mid",
        vec![
            tool_round("ReadFile", "r1", serde_json::json!({"path": "note.txt"})),
            text_round("完成"),
        ],
        None,
        Some(Box::new(|queue: &SteeringQueue| {
            queue.push_steering(ava_server::steering::PendingMessage::text(
                "中途插话：顺便看下 note.txt",
            ));
        })),
    )
    .await;

    let requests = run.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "插话触发续轮：应有第二次请求");
    let first = context_text(&requests[0]);
    let second = context_text(&requests[1]);
    assert!(!first.contains("中途插话"), "requests[0]: {first}");
    assert!(second.contains("中途插话"), "requests[1]: {second}");
    // 返回即出队：run 结束后队列应已排空。
    assert!(run.queue.take_steering().is_empty(), "插话应已被 run 消费");
    cleanup(&run.fx);
}

// ============================================================================
// 子代理身份复用（R2：subagent-compaction-history-reuse-design）
// ============================================================================

/// 请求上下文各消息的首文本块（消息级断言面）。
fn msg_texts(ctx: &LlmRequestContext) -> Vec<String> {
    ctx.messages
        .iter()
        .map(|m| {
            m.content
                .iter()
                .find_map(|b| match b {
                    InputContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        })
        .collect()
}

/// 两段委派场景产物（同 fixture 连续两次装配 + 主 run，验证跨 run 身份复用）。
struct TwoPhase {
    /// 阶段 2 子 LLM 请求上下文（水合 / 压缩断言面）。
    phase2_child_requests: Arc<Mutex<Vec<LlmRequestContext>>>,
    /// 阶段 2 主 run 消息（ToolResult 断言面）。
    new_messages2: Vec<AgentMessage>,
    /// 两阶段合计的子代理事件。
    events: Arc<Mutex<Vec<SessionEvent>>>,
    fx: Fixture,
}

/// 同 fixture 驱动两段委派：阶段 1 fresh 委派（spawn1），阶段 2 同身份再委派
/// （spawn2，可带 resume_history）；每段独立子脚本流与请求收集器。
async fn run_two_phase(
    tag: &str,
    child1_scripts: Vec<Vec<LlmStreamItem>>,
    spawn1: serde_json::Value,
    child2_scripts: Vec<Vec<LlmStreamItem>>,
    spawn2: serde_json::Value,
) -> TwoPhase {
    let fx = fixture(tag).await;
    let (emit, events) = event_collector();

    // 阶段 1：fresh 委派。
    let child1 = Arc::new(ScriptedStream {
        requests: Arc::new(Mutex::new(Vec::new())),
        scripts: child1_scripts,
    });
    let mut out1 = assemble_subagent(&fx, &emit, child1, false).await;
    out1.llm = Arc::new(ScriptedStream {
        requests: Arc::new(Mutex::new(Vec::new())),
        scripts: vec![tool_round("SpawnAgent", "t1", spawn1), text_round("收到")],
    });
    // 主 sink：AgentEvent → 子代理事件合成（M10 生产 runner 的接线形态）。
    let sink1: EventSink = subagent_sink(&emit);
    run_agent_loop(
        vec![AgentMessage::user_text("第一段")],
        &mut out1.context,
        &out1.config,
        &CancellationToken::new(),
        out1.llm.clone(),
        sink1,
    )
    .await
    .expect("phase1 loop");

    // 阶段 2：同身份再委派（独立子流 + 请求收集器）。
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    let child2 = Arc::new(ScriptedStream {
        requests: Arc::clone(&requests2),
        scripts: child2_scripts,
    });
    let mut out2 = assemble_subagent(&fx, &emit, child2, false).await;
    out2.llm = Arc::new(ScriptedStream {
        requests: Arc::new(Mutex::new(Vec::new())),
        scripts: vec![tool_round("SpawnAgent", "t2", spawn2), text_round("完成")],
    });
    let sink2: EventSink = subagent_sink(&emit);
    let new_messages2 = run_agent_loop(
        vec![AgentMessage::user_text("第二段")],
        &mut out2.context,
        &out2.config,
        &CancellationToken::new(),
        out2.llm.clone(),
        sink2,
    )
    .await
    .expect("phase2 loop")
    .messages;

    TwoPhase {
        phase2_child_requests: requests2,
        new_messages2,
        events,
        fx,
    }
}

/// H fresh→resume 两段委派全链路（R2.3/R2.4）：同身份第二段委派（resume_history）
/// 水合第一段历史——子请求上下文 = [user, assistant 汇报, 新 prompt]；named
/// sidechain 单文件累积两段内容。
#[tokio::test]
async fn resume_delegation_hydrates_prior_history() {
    let two = run_two_phase(
        "resume-hydrate",
        vec![text_round("第一次报告")],
        serde_json::json!({"prompt": "第一次任务", "agent_key": "rust-expert"}),
        vec![text_round("第二次报告")],
        serde_json::json!({"prompt": "第二次任务", "agent_key": "rust-expert", "resume_history": true}),
    )
    .await;

    // 阶段 2 子请求：水合历史 + 新 prompt（顺序 = user → assistant → 新 prompt）。
    let reqs = two.phase2_child_requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 1, "resume 后单请求直答");
    let texts = msg_texts(&reqs[0]);
    assert_eq!(texts.len(), 3, "texts: {texts:?}");
    assert_eq!(texts[0], "第一次任务");
    assert_eq!(texts[1], "第一次报告");
    assert_eq!(texts[2], "第二次任务");

    // 父收第二段 ToolResult。
    let tool_text = tool_result_text(&two.new_messages2[2]);
    assert!(tool_text.contains("第二次报告"), "tool result: {tool_text}");

    // 第二段 Done 事件贯穿同一 agent_id（同身份命名空间）。
    let got = two.events.lock().unwrap().clone();
    assert!(
        matches!(&got[got.len() - 1],
            SessionEvent::SubagentDone { label, result, agent_id: Some(agent_id), .. }
            if label == "SpawnAgent" && result == "第二次报告" && agent_id.ends_with("-rust-expert")),
        "events: {got:?}"
    );

    // named sidechain 单文件累积两段（文件名 = 身份作用域契约）。
    let files = sidechain_files(&two.fx);
    assert_eq!(files.len(), 1, "files: {files:?}");
    assert_eq!(
        files[0].file_name().unwrap().to_string_lossy(),
        "named-sess-1-rust-expert.jsonl",
        "files: {files:?}"
    );
    let raw = std::fs::read_to_string(&files[0]).unwrap();
    assert!(raw.contains("第一次任务"), "sidechain: {raw}");
    assert!(raw.contains("第二次任务"), "sidechain: {raw}");
    cleanup(&two.fx);
}

/// I resume + 超阈值自动压缩（R1/R2.4）：F4 语义下第一段单 user 无处可折
/// （huge prompt 单条超出保留窗预算，保留窗回扫饱和后起点落在它身上，
/// `select_fold_range` 返回 None 零缩减放行）；第二段 resume 注入新 prompt
/// 后历史超阈值，保留窗预算回扫在尾部近期原文（第一次报告 > 32K 预算）处
/// 饱和——超大旧史折叠进摘要，子请求视图 = [摘要, 窗口原文, 新 prompt]，
/// 全史仍留档 named sidechain（压缩只折叠视图）。
#[tokio::test]
async fn resume_over_threshold_folds_history_keeping_latest_prompt() {
    let huge = format!("explore: {}", "x".repeat(800_000));
    // 尾部回复须超过保留窗预算（窗口 200K × 0.16 = 32K token ≈ 128K 字符），
    // 回扫才会停在这条上、把 huge prompt 圈进折叠区间。
    let report = format!("第一次报告:{}", "y".repeat(180_000));
    let two = run_two_phase(
        "resume-compact",
        vec![text_round(&report)],
        serde_json::json!({ "prompt": huge, "agent_key": "k1" }),
        vec![text_round("第二次报告")],
        serde_json::json!({"prompt": "第二次任务", "agent_key": "k1", "resume_history": true}),
    )
    .await;

    let reqs = two.phase2_child_requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 1);
    let texts = msg_texts(&reqs[0]);
    assert_eq!(texts.len(), 3, "视图 = [摘要, 保留窗口]: {texts:?}");
    // 摘要经包装 user 消息进入视图（包装前缀 = 压缩/边界路径的确定性标记）。
    assert!(
        texts[0].contains("This session is being continued"),
        "texts[0]: {}",
        texts[0]
    );
    assert!(
        texts[1].starts_with("第一次报告:"),
        "保留窗口近期原文: {}",
        &texts[1][..40.min(texts[1].len())]
    );
    assert_eq!(texts[2], "第二次任务");
    let sent = serde_json::to_string(&reqs[0].messages).unwrap_or_default();
    assert!(!sent.contains("explore: xxxxx"), "超大 prompt 已折叠出视图");

    // 全史仍留档 named sidechain（压缩只折叠视图，不改持久上下文）。
    let files = sidechain_files(&two.fx);
    assert_eq!(files.len(), 1, "files: {files:?}");
    let raw = std::fs::read_to_string(&files[0]).unwrap();
    assert!(raw.contains("explore: xxxxx"), "超大 prompt 留档 sidechain");
    cleanup(&two.fx);
}

/// J 同身份并行排队（R2.5）：同批次两次 SpawnAgent 传同一显式 agent_key 共享身份
/// 命名空间，在身份锁上串行——进度事件不交错（首个 Done 前的进度同属一个 run），
/// 两个 Done 共用同一 named sidechain（同一 agent_id）；fresh（resume=false）不水合，
/// 第二个请求不含第一个 run 的任务文本。
/// 注：内置类型（general-purpose 等）无显式 agent_key 时不落身份（fresh，并行隔离，
/// 见 host.rs 身份解析）——同身份排队语义须经显式 agent_key 表达。
#[tokio::test]
async fn same_identity_parallel_delegation_queues() {
    let delegation = run_with_scripts(
        "queue",
        false,
        vec![text_round("报告A"), text_round("报告B")],
        vec![
            tool_round2(
                "SpawnAgent",
                "t1",
                serde_json::json!({"prompt": "任务A", "agent_key": "shared"}),
                "SpawnAgent",
                "t2",
                serde_json::json!({"prompt": "任务B", "agent_key": "shared"}),
            ),
            text_round("完成"),
        ],
    )
    .await;

    let got = delegation.events.lock().unwrap().clone();
    // 两个 run 都完成，且共用同一 named sidechain（同一 agent_id）。
    assert_eq!(
        got.iter()
            .filter(|e| matches!(e, SessionEvent::SubagentDone { .. }))
            .count(),
        2
    );
    let agent_ids: HashSet<String> = got
        .iter()
        .filter_map(|e| match e {
            SessionEvent::SubagentDone { agent_id, .. } => agent_id.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(agent_ids.len(), 1, "同身份共享 named sidechain: {got:?}");

    // 串行化：首个 Done 之前的进度全部同属一个 run（thought 与其 result 同源；
    // Started 在工具层先于锁获取发射，不算交错）。
    let done_idx = got
        .iter()
        .position(|e| matches!(e, SessionEvent::SubagentDone { .. }))
        .expect("done");
    let first_result = match &got[done_idx] {
        SessionEvent::SubagentDone { result, .. } => result.clone(),
        _ => unreachable!(),
    };
    assert!(
        got[..done_idx].iter().all(|e| match e {
            SessionEvent::SubagentStarted { .. } => true,
            SessionEvent::SubagentProgress { thought, .. } => {
                thought.is_empty() || *thought == first_result
            }
            _ => false,
        }),
        "首个 Done 前的进度应同属一个 run: {got:?}"
    );

    // 单一 named 文件；两个子请求各含一个任务（fresh 不水合，互不含对方任务文本）。
    let files = sidechain_files(&delegation.fx);
    assert_eq!(files.len(), 1, "files: {files:?}");
    assert!(
        files[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("named-"),
        "files: {files:?}"
    );
    let reqs = delegation.child_requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "两个 run 各一次子请求");
    let texts0 = msg_texts(&reqs[0]);
    let texts1 = msg_texts(&reqs[1]);
    assert_eq!(texts0.len(), 1, "texts0: {texts0:?}");
    assert_eq!(texts1.len(), 1, "texts1: {texts1:?}");
    assert_eq!(
        texts0[0].contains("任务A"),
        !texts1[0].contains("任务A"),
        "两请求各含一个任务: {texts0:?} | {texts1:?}"
    );
    assert_eq!(
        texts0[0].contains("任务B"),
        !texts1[0].contains("任务B"),
        "第二 run 未水合第一 run 的任务: {texts0:?} | {texts1:?}"
    );
    cleanup(&delegation.fx);
}
