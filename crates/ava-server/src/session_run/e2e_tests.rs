#![allow(deprecated)]
//! session_run 端到端测试（M10b2，设计 `docs/ava-server/design/ava-m10-engine-removal-design.md`
//! §4.1/§4.7 与 §6 M10b 行验收）：经 `SessionRunHost::start_run` 驱动完整 run
//! （装配 → harness 主循环 → 复合 sink），验证事件序列与 transcript 落盘语义。
//!
//! 落位 crate 内（`SessionRunHandle` 为 pub(crate) 类型 + pub(crate) 字段，
//! 集成测试无法构造——设计 §9 偏差记录）。场景：
//!
//! 1. **审批**：manual 模式 write 风险工具 → permission_required → Deny →
//!    tool_end{denied} → pending 表终态清空；
//! 2. **steering**：Turn 中提交 → `Queued` + InputQueued → 轮边界
//!    claim_next_turn 消费开启新轮 → 注入 InputInjected（uuid 与落盘 user
//!    item 同源；每 turn 轻载荷 turn_end，run 终态收口为单个 run_end）；
//! 3. **子代理**：Worker 编排工具后台派发 → Started + TaskCreated 合成，主 run 不阻塞；
//! 4. **自动压缩**：阈值极小 → 请求前 auto 保留窗折叠 + notice 落盘/广播 + meter 入账；
//! 5. **reactive 自愈**：prompt_too_long → 静默自愈（窗口覆盖 + 审计落盘 +
//!    手动压缩 + 续跑）→ 单终态 completed（M4 轮级合并，设计 §4.7 偏差收敛）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ava_harness::agents::{TaskRegistry, TaskStatus};
use ava_harness::message::{AgentMessage, AssistantMessage};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::{ApprovalOutcome, Approver, PermissionRequest, ToolMetadata};
use ava_harness::{LlmStreamItem, StreamDelta};
use ava_providers::error::{ApiError, Result as PResult};
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::ToolCall;
use ava_providers::types::{
    ContentBlock, ContentBlockDelta, MessageRequest, MessageResponse, ToolDefinition, Usage,
};
use ava_providers::{InputContentBlock, ModelCapabilities, Provider, RetryListener, StreamEvent};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::assembly::test_support::ScriptedStream;
use crate::assembly::{AssemblyDeps, AssemblyScope, ToolSearchMode};
use crate::bridges::subagent::SubagentEmitter;
use crate::bridges::transcript::TranscriptBridge;
use crate::mcp::McpManager;
use crate::plugins::PluginManager;
use crate::providers::router::{entry_from_input, ProviderRouter};
use crate::sessions::{ApprovalTier, SessionModeState, SessionPermissionEngine, WorkflowState};
use crate::steering::SteeringQueue;
use crate::subagent::SubagentWiring;
use ava_harness::compaction::{CompactionConfig, CompactionStrategy, Compactor};

use super::compaction::{build_strategy, CompactionSetup};

/// legacy 模式字符串 → 两轴状态（plan 落工作流轴，其余落档位轴）。
fn mode_state(mode: &str) -> SessionModeState {
    let state = SessionModeState::new(ApprovalTier::from_tier_str(mode).unwrap_or_default());
    if mode == "plan" {
        state.set_workflow(WorkflowState::Plan);
    }
    state
}
use super::event::SessionEvent;
use super::{
    RunInput, RunSource, SessionBroadcast, SessionRunHandle, SessionRunHost, StartOutcome,
};

type Emitted = Arc<Mutex<Vec<SessionEvent>>>;
type SubEmitted = Arc<Mutex<Vec<SessionEvent>>>;

// ---- 脚本桩 ----

/// 主装配脚本桩：实现 `Provider`，`stream_message` 按 FIFO 弹脚本返回
/// `StreamEvent` 流；每次请求记录报文（供压缩视图断言）并通知 `on_request`。
/// 第 `gate_after` 次请求挂起直到 gate 放行（steering 场景时序控制）。
struct ScriptedProvider {
    scripts: Mutex<Vec<Vec<StreamEvent>>>,
    requests: Mutex<Vec<MessageRequest>>,
    on_request: Notify,
    gate_after: usize,
    gate: Arc<Notify>,
}

impl ScriptedProvider {
    fn new(scripts: Vec<Vec<StreamEvent>>, gate_after: usize) -> (Arc<Self>, Arc<Notify>) {
        let gate = Arc::new(Notify::new());
        let provider = Arc::new(Self {
            scripts: Mutex::new(scripts),
            requests: Mutex::new(Vec::new()),
            on_request: Notify::new(),
            gate_after,
            gate: Arc::clone(&gate),
        });
        (provider, gate)
    }
}

#[async_trait::async_trait]
impl Provider for ScriptedProvider {
    async fn send_message(
        &self,
        _r: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> PResult<MessageResponse> {
        Err(ApiError::MissingField("e2e 走流式路径".into()))
    }

    async fn stream_message(
        &self,
        r: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> PResult<EventStream> {
        let idx = {
            let mut reqs = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
            reqs.push(r.clone());
            reqs.len()
        };
        self.on_request.notify_one();
        if idx == self.gate_after {
            self.gate.notified().await;
        }
        let script = {
            let mut scripts = self.scripts.lock().unwrap_or_else(PoisonError::into_inner);
            if scripts.is_empty() {
                vec![StreamEvent::Error {
                    message: "script exhausted".into(),
                }]
            } else {
                scripts.remove(0)
            }
        };
        Ok(Box::new(futures_util::stream::iter(script.into_iter().map(Ok))) as EventStream)
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }

    fn capabilities(&self, _model: &str) -> ModelCapabilities {
        ModelCapabilities {
            tools: true,
            ..ModelCapabilities::default()
        }
    }
}
/// 文本回复脚本段（`stop_reason = end_turn`）。
fn text_events(text: &str, input_tokens: u32, output_tokens: u32) -> Vec<StreamEvent> {
    vec![
        StreamEvent::MessageStart,
        StreamEvent::ContentBlockStart {
            index: 0,
            block: ContentBlock::Text { text: text.into() },
        },
        StreamEvent::ContentBlockStop { index: 0 },
        StreamEvent::MessageDelta {
            usage: Some(Usage {
                input_tokens,
                output_tokens,
                ..Usage::default()
            }),
            stop_reason: Some("end_turn".into()),
        },
        StreamEvent::MessageStop,
    ]
}

/// 工具调用脚本段（`stop_reason = tool_use`）。
fn tool_call_events(id: &str, name: &str, args: Value) -> Vec<StreamEvent> {
    vec![
        StreamEvent::MessageStart,
        StreamEvent::ContentBlockStart {
            index: 0,
            block: ContentBlock::ToolUse {
                id: id.into(),
                name: name.into(),
                input: args,
            },
        },
        StreamEvent::ContentBlockStop { index: 0 },
        StreamEvent::MessageDelta {
            usage: Some(Usage {
                input_tokens: 50,
                output_tokens: 10,
                ..Usage::default()
            }),
            stop_reason: Some("tool_use".into()),
        },
        StreamEvent::MessageStop,
    ]
}

// ---- 测试工具 / 审批器 ----

/// 回显工具：write 风险 + 需审批（manual 模式审批流触发；full 模式直放）。
#[derive(Clone)]
struct EchoTool;

impl AgentTool for EchoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Echo".into(),
            description: Some("echo input".into()),
            input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "write".into(),
            requires_approval: true,
            category: "test".into(),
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
            // panic 兜底路径验证钩子：text="panic-now" 时模拟工具实现缺陷
            // （整任务 unwind）。
            if arguments.get("text").and_then(Value::as_str) == Some("panic-now") {
                panic!("intentional panic for cleanup-guard test");
            }
            let value = json!({ "echo": arguments });
            Ok(AgentToolResult {
                content: vec![ContentBlock::Text {
                    text: value.to_string(),
                }],
                details: value,
                terminate: false,
                added_tool_names: Vec::new(),
            })
        })
    }
}

/// 固定决策 fake 审批器（Deny 收场路径）。
struct FakeApprover;

#[async_trait::async_trait]
impl Approver for FakeApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        ApprovalOutcome::Deny
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        false
    }
}

/// 挂起型审批器：`approve` 永不返回（无内部取消竞速、无超时——对齐真实
/// [`WsApprover`](crate::approval::ws_approver::WsApprover) 的无超时等待语义，
/// 取消责任在桥层 run-cancel select）。用于锁定「审批等待中的中断必须收口
/// run」契约：审批等待无时间超时后，run-cancel 槽是唯一取消路径。
struct PendingApprover;

#[async_trait::async_trait]
impl Approver for PendingApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        std::future::pending().await
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        false
    }
}

/// e2e 专用短摘要桩：固定短输出，保证 `pre > post` 可验证压缩收益。
/// （[`ava_harness::compaction::StubSummarizer`] 回显全文 + persist payload JSON 模板
/// 开销，post 恒大于 pre，无法用作压缩收益断言；其回显行为由自身单测锁定。）
struct E2eSummarizer;

impl Compactor for E2eSummarizer {
    fn compact(
        &self,
        messages: &[AgentMessage],
        /*ctx*/ _: &ava_harness::compaction::CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        let count = messages.len();
        Box::pin(async move {
            if count == 0 {
                return None;
            }
            Some(format!("[compacted] {count} 条消息"))
        })
    }
}

// ---- 脚手架 ----

struct RigSpec {
    /// 权限模式（manual / full）。
    mode: &'static str,
    /// 脚本段（每次 LLM 请求一段，FIFO）。
    scripts: Vec<Vec<StreamEvent>>,
    /// 第 N 次请求挂起等待 gate（0 = 不挂）。
    gate_after: usize,
    /// 挂子代理接线（Worker 编排面 + 独立子 run llm 脚本）。
    subagent: bool,
    /// 压缩配置（Some → 会话级压缩策略）。
    compaction: Option<CompactionConfig>,
    /// 额外注册的路由模型（(裸名, 显式总窗口)），窗口 0 = 不配置显式能力；
    /// 空 = 仅默认 model-e2e（不配置显式窗口，保持既有场景语义）。
    models: Vec<(&'static str, u32)>,
    /// 自定义审批器（None = 固定 Deny 即收场的 [`FakeApprover`]）。
    approver: Option<Arc<dyn Approver>>,
}

struct Rig {
    host: Arc<SessionRunHost>,
    provider: Arc<ScriptedProvider>,
    gate: Arc<Notify>,
    emitted: Emitted,
    sub_events: SubEmitted,
    task_registry: Option<Arc<TaskRegistry>>,
    bridge: TranscriptBridge,
    strategy: Option<Arc<CompactionStrategy>>,
    transcript: Arc<Mutex<ava_harness::transcript::Session>>,
    session_id: String,
    ws: PathBuf,
    data_dir: PathBuf,
}

async fn build_rig(tag: &str, spec: RigSpec) -> Rig {
    build_rig_with(tag, spec, /*resident*/ true).await
}

/// `resident=false` 不注入常驻门面依赖，`start_run` 落 per-run spawn 分支
/// （一次性 run；S3 灰度驱动切换的对拍载体）。
async fn build_rig_with(tag: &str, spec: RigSpec, resident: bool) -> Rig {
    let ws = std::env::temp_dir().join(format!("ava_e2e_{tag}_ws_{}", std::process::id()));
    let data_dir = std::env::temp_dir().join(format!("ava_e2e_{tag}_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let (provider, gate) = ScriptedProvider::new(spec.scripts, spec.gate_after);
    let mut router = ProviderRouter::new();
    // 模型注册：spec.models 非空时按 (裸名, 显式总窗口) 循环注册（窗口 0 =
    // 不配置显式能力，走静态表/默认解析）；空 = 仅默认 model-e2e 无显式能力。
    let extra_models = spec
        .models
        .iter()
        .map(|(m, w)| (*m, *w))
        .collect::<Vec<_>>();
    let route_models = if extra_models.is_empty() {
        vec![("model-e2e", 0u32)]
    } else {
        extra_models
    };
    for (model_id, window) in route_models {
        let caps = (window > 0).then(|| ModelCapabilities {
            context_window_input: Some(window),
            ..ModelCapabilities::default()
        });
        let rec = crate::providers::ModelRecord {
            id: format!("prov-e2e:{model_id}"),
            provider_name: "prov-e2e".into(),
            model_id: model_id.into(),
            display_name: model_id.into(),
            base_url: Some("http://localhost/v1".into()),
            protocol: None,
            kind: "chat".into(),
            entry: entry_from_input("prov-e2e", model_id.to_string(), None, caps),
            source: "manual".into(),
            enabled: true,
            last_test_ok: None,
            last_test_at: None,
        };
        router.register_route_model(rec, provider.clone());
    }

    let store = ava_harness::transcript::SessionStore::new(&data_dir, &ws).unwrap();
    // 固定会话 id（load_or_create）：与装配侧 load_history(session_id) 同源，
    // 跨 run 历史水合才能读到先前 turn 的落盘消息（Session::start 随机 id 找不到文件）。
    let session_id = format!("e2e-{tag}");
    let transcript = Arc::new(Mutex::new(
        ava_harness::transcript::Session::open_or_start(
            &store.store_dir,
            &store.workspace_root,
            &session_id,
        )
        .unwrap(),
    ));
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let broadcast: SessionBroadcast = {
        let emitted = Arc::clone(&emitted);
        Arc::new(move |_sid: &str, event: &SessionEvent| {
            emitted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event.clone());
        })
    };

    // 子代理接线：事件收集器 + 独立子 run llm（一段文本脚本即止，主/子流解耦）。
    let sub_events: SubEmitted = Arc::new(Mutex::new(Vec::new()));
    let mut task_registry = None;
    let subagent = spec.subagent.then(|| {
        let sub_events = Arc::clone(&sub_events);
        let emitter: SubagentEmitter = Arc::new(move |e: &SessionEvent| {
            sub_events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(e.clone());
        });
        let registry = Arc::new(TaskRegistry::new());
        task_registry = Some(Arc::clone(&registry));
        let sub_script = vec![
            LlmStreamItem::Delta(StreamDelta::Text {
                text: "子报告".into(),
            }),
            LlmStreamItem::Done(AssistantMessage {
                content: vec![ContentBlock::Text {
                    text: "子报告".into(),
                }],
                ..AssistantMessage::empty("model-e2e")
            }),
        ];
        SubagentWiring {
            emitter,
            parent_approval: None,
            plan_gate: None,
            task_registry: registry,
            expert_store: None,
            team_tools_enabled: false,
            worktree_manager: None,
            llm: Some(Arc::new(ScriptedStream::new(
                Arc::new(Mutex::new(Vec::new())),
                vec![sub_script],
            ))),
        }
    });

    // 会话级压缩策略（先于句柄构造；事件经同一 broadcast 通道进 emitted）。
    let strategy = spec.compaction.map(|config| {
        build_strategy(
            &session_id,
            Arc::clone(&transcript),
            CompactionSetup {
                config,
                summarizer: Arc::new(E2eSummarizer),
                overhead_tokens: 0,
                ws_root: ws.clone(),
            },
            &broadcast,
            CancellationToken::new(),
            None,
        )
    });

    let handle = Arc::new(SessionRunHost::build_handle(RigHandleDeps {
        data_dir: data_dir.clone(),
        router: Arc::new(Mutex::new(router)),
        ws: ws.clone(),
        session_id: session_id.clone(),
        mode: spec.mode,
        subagent,
        transcript: Arc::clone(&transcript),
        compaction: strategy.clone(),
        approver: spec.approver.clone(),
    }));
    let bridge = handle.bridge();

    // 路径 A 常驻 driver：注入门面依赖标记，使 `start_run` 走常驻 driver 投递
    // 路径（空闲 run 收敛为投递 inbox + 唤醒常驻 driver），覆盖 per-run spawn
    // 路径——e2e 场景据此验证常驻语义。`resident=false` 保持未注入，落 per-run
    // spawn 分支（一次性 run）。
    let host = SessionRunHost::new(broadcast);
    let host = if resident {
        host.with_facade_deps(crate::session_run::resident::FacadeDeps)
    } else {
        host
    };
    let host = Arc::new(host);
    SessionRunHost::register(&host, Arc::clone(&handle));
    Rig {
        host,
        provider,
        gate,
        emitted,
        sub_events,
        task_registry,
        bridge,
        strategy,
        transcript,
        session_id,
        ws,
        data_dir,
    }
}

/// 句柄构造材料（测试专用装配；字段与 `SessionRunHandle` 一一对应）。
struct RigHandleDeps {
    data_dir: PathBuf,
    router: Arc<Mutex<ProviderRouter>>,
    ws: PathBuf,
    session_id: String,
    mode: &'static str,
    subagent: Option<SubagentWiring>,
    transcript: Arc<Mutex<ava_harness::transcript::Session>>,
    compaction: Option<Arc<CompactionStrategy>>,
    /// 自定义审批器（None = 固定 Deny 即收场的 [`FakeApprover`]）。
    approver: Option<Arc<dyn Approver>>,
}

impl SessionRunHost {
    /// 测试装配入口：直构会话句柄（生产 M10c 由会话服务装配）。
    fn build_handle(deps: RigHandleDeps) -> super::SessionRunHandle {
        let RigHandleDeps {
            data_dir,
            router,
            ws,
            session_id,
            mode,
            subagent,
            transcript,
            compaction,
            ..
        } = deps;
        // mcp/plugins 借用 data_dir/ws，须先于字段 move 构造。
        let mcp = Arc::new(McpManager::new(&ws, false));
        let plugins = Arc::new(PluginManager::new(&data_dir, &ws));
        // 权限引擎与 plan 分节注入共用同一模式状态（legacy 模式串 → 两轴）。
        let mode_state = Arc::new(mode_state(mode));
        let partition = Arc::new(ava_harness::transcript::UserPartition::public(&data_dir));
        SessionRunHandle {
            deps: AssemblyDeps {
                data_dir,
                partition,
                router,
                default_model: "prov-e2e:model-e2e".into(),
                mcp,
                plugins,
                extra_tools: vec![Arc::new(EchoTool) as Arc<dyn ava_harness::tool::AgentTool>],
                creative: None,
                workflow: None,
                orchestration: None,
                comfy: None,
                tts: None,
                subagent_limits: Default::default(),
                completion_delivery: None,
            },
            workspace_path: ws,
            session_id,
            agent_name: Mutex::new(None),
            steering: Some(Arc::new(SteeringQueue::new())),
            permissions: SessionPermissionEngine {
                state: Arc::clone(&mode_state),
            },
            approver: deps.approver.unwrap_or_else(|| Arc::new(FakeApprover)),
            // 审批元数据经装配输出收集（Echo=write 触发 manual 审批）。
            hooks: None,
            interactive: None,
            skill: None,
            skill_search: None,
            subagent,
            scope: AssemblyScope::Session,
            reminder_bus: Arc::new(ava_harness::ReminderBus::empty()),
            runtime_context: None,
            swarm_mode: Arc::new(Mutex::new(false)),
            transcript,
            // 投影契约 Phase 1：测试装配不注册观察者（run 语义验证与投影正交），
            // 仅占位挂载满足句柄字段契约。
            projection: Arc::new(Mutex::new(
                crate::session_projection::SessionProjectionDriver::new(Default::default()),
            )),
            compaction,
            active: Mutex::new(None),
            run_cancel: Arc::new(Mutex::new(CancellationToken::new())),
            pending_meta: Mutex::new(Vec::new()),
            agent_prompt: Mutex::new(None),
            approval_metadata: Arc::new(Mutex::new(HashMap::new())),
            goal: None,
            turn_source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
            todo_store_path: None,
            active_tools: Mutex::new(None),
            registry: Mutex::new(None),
            turn_overrides: Mutex::new(None),
            prompt_anchor: Mutex::new(None),
            pending_force: Mutex::new(None),
            force_pull_up: std::sync::OnceLock::new(),
            session_wiring: std::sync::OnceLock::new(),
            session_approval: std::sync::OnceLock::new(),
            escalation_emit: Arc::new(std::sync::OnceLock::new()),
            auto_review: None,
            cua_targets: None,
        }
    }
}
impl Rig {
    fn run_input(&self, text: &str) -> RunInput {
        RunInput {
            content: vec![InputContentBlock::Text { text: text.into() }],
            meta_contexts: Vec::new(),
            model: None,
            agent_prompt: None,
            source: RunSource::User,
            // 本文件验证审批/steering/子代理/压缩语义，与发现式装配正交：
            // 脚本直接调用非 core 桩工具，切 Off 保持全量直出（否则被延迟化，
            // 脚本不再命中预期路径）。
            tool_search_mode: ToolSearchMode::Off,
            ..Default::default()
        }
    }

    /// 轮询直至 run_end 事件达到 count（终态收尾完成；超时 panic）。
    async fn wait_run_ends(&self, count: usize) -> Vec<SessionEvent> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let got = {
                let events = self.emitted.lock().unwrap_or_else(PoisonError::into_inner);
                events
                    .iter()
                    .filter(|e| matches!(e, SessionEvent::RunEnd { .. }))
                    .count()
            };
            if got >= count {
                return self
                    .emitted
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
            }
            if tokio::time::Instant::now() >= deadline {
                let t = types(&self.emitted.lock().unwrap_or_else(PoisonError::into_inner));
                panic!("等待 run_end({count}) 超时，已收 {got}: {t:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// 等待后台 worker 任务收尾（避免 cleanup 与子 run 写盘竞态）。
    async fn wait_worker_done(&self, task_id: &str) {
        let registry = self.task_registry.as_ref().unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let done = registry.get(task_id).is_some_and(|info| {
                matches!(info.status, TaskStatus::Completed | TaskStatus::Failed)
            });
            if done {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("等待 worker {task_id} 收尾超时");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.ws);
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

/// 事件类型序列（serde tag 视图）。
fn types(events: &[SessionEvent]) -> Vec<String> {
    serde_json::to_value(events)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["type"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// 过滤投影帧（message_upserted）后的事件视图——按首元素 /
/// 次序做结构断言的测试用（投影载荷与时序由流式工具参数测试单独覆盖）。
fn loop_events(events: Vec<SessionEvent>) -> Vec<SessionEvent> {
    events
        .into_iter()
        .filter(|e| !matches!(e, SessionEvent::Message { .. }))
        .collect()
}

// ---- 场景 0：一次性 run（per-run spawn 分支） ----

#[tokio::test]
#[serial]
async fn one_shot_run_completes_and_persists_turn() {
    // 覆盖 `start_run` 的 per-run spawn 分支（未注入常驻门面依赖）。该分支经
    // `session_run::driver` 走 harness 门面装配主循环，本用例断言其外部语义
    // （事件序列 + 落盘 + 模型请求）。
    let rig = build_rig_with(
        "one_shot",
        RigSpec {
            mode: "full",
            scripts: vec![text_events("收到", 10, 5)],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
        /*resident*/ false,
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("跑起来"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    let events = loop_events(rig.wait_run_ends(1).await);
    let t = types(&events);
    assert_eq!(t[0], "turn_start");
    let last = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "completed");

    // 主输入进模型请求且以 user item 落盘（一次性 run 的上下文装配生效）。
    let requests = rig
        .provider
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages.iter().any(|m| {
        m.content
            .iter()
            .any(|b| matches!(b, InputContentBlock::Text { text } if text.contains("跑起来")))
    }));
    let user_items = rig
        .bridge
        .items()
        .iter()
        .filter(|i| {
            i.item_type == "user"
                && i.message.as_ref().is_some_and(|m| {
                    m.content.iter().any(|b| {
                        matches!(
                            b,
                            ava_harness::transcript::TranscriptBlock::Text { text }
                                if text.contains("跑起来")
                        )
                    })
                })
        })
        .count();
    assert_eq!(user_items, 1, "主输入应以 user item 落盘");
    // 助手文本进流（run 正常收口，非错误终态）。
    assert!(
        t.iter().any(|x| x == "assistant_message"),
        "应收到助手消息事件: {t:?}"
    );
    rig.cleanup();
}

// ---- 场景 1：审批 Deny ----

#[tokio::test]
#[serial]
async fn approval_deny_blocks_tool_and_clears_pending() {
    let rig = build_rig(
        "approve",
        RigSpec {
            mode: "manual",
            scripts: vec![
                tool_call_events("c1", "Echo", json!({"text": "hi"})),
                text_events("好的", 100, 10),
            ],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("跑起来"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    let events = loop_events(rig.wait_run_ends(1).await);
    let t = types(&events);

    // 审批流事件齐全：permission_required + tool_end{denied}。
    assert_eq!(t[0], "turn_start");
    assert!(
        t.contains(&"permission_required".to_string()),
        "events: {t:?}"
    );
    assert!(t.contains(&"tool_start".to_string()));
    let idx = t.iter().position(|x| x == "tool_end").unwrap();
    let v = serde_json::to_value(&events[idx]).unwrap();
    assert_eq!(v["name"], "Echo");
    assert_eq!(v["is_error"], true);
    assert_eq!(v["reason"], "denied by user");
    assert_eq!(v["result"], Value::Null);
    // denied 轮不计错误：终态 completed。
    let last = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "completed");
    // pending 表终态清空。
    assert!(rig
        .host
        .pending_table()
        .lock()
        .unwrap()
        .get(&rig.session_id)
        .is_none());
    // 落盘：user + assistant(tooluse) + notice(asked) + notice(decided) +
    // assistant(toolresult) + assistant(final) + result（成对审批审计 notice）。
    let items = rig.bridge.items();
    let item_types: Vec<&str> = items.iter().map(|i| i.item_type.as_str()).collect();
    assert_eq!(
        item_types,
        vec![
            "user",
            "assistant",
            "notice",
            "notice",
            "assistant",
            "assistant",
            "result"
        ]
    );
    // 审计对：asked/decided 同 id 配对，outcome 落闭集值 rejected。
    assert_eq!(items[2].subtype.as_deref(), Some("approval/asked"));
    assert_eq!(items[3].subtype.as_deref(), Some("approval/decided"));
    let notice_text =
        |i: &ava_harness::transcript::TranscriptItem| match &i.message.as_ref().unwrap().content[0]
        {
            ava_harness::transcript::TranscriptBlock::Text { text } => text.clone(),
            _ => panic!("notice 应为文本块"),
        };
    let asked: Value = serde_json::from_str(&notice_text(&items[2])).unwrap();
    let decided: Value = serde_json::from_str(&notice_text(&items[3])).unwrap();
    assert_eq!(asked["tool"], "Echo");
    assert_eq!(asked["call_id"], "c1");
    assert_eq!(decided["id"], asked["id"]);
    assert_eq!(decided["outcome"], "rejected");
    assert_eq!(decided["reason"], "denied by user");
    rig.cleanup();
}

// ---- 场景 1b：审批等待中的中断（run-cancel 竞速槽契约） ----

#[tokio::test]
#[serial]
async fn interrupt_unblocks_pending_approval_wait() {
    // 审批等待无时间超时（600s 兜底已移除，对齐 dsh 无超时审批），取消唯一
    // 路径是 run-cancel 竞速槽——interrupt 置位 active 令牌后，桥层 select
    // 弃用审批等待、引擎检查点合成 Aborted 收口。槽不随 run 轮换（回归：
    // assemble_run 未写槽）则审批等待永挂 → run 永不收口 → busy 残留 →
    // 后续提交全部静默排队。挂起型审批器对齐真实 WsApprover 语义。
    let rig = build_rig(
        "approval_cancel",
        RigSpec {
            mode: "manual",
            scripts: vec![tool_call_events("c1", "Echo", json!({"text": "hi"}))],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: Some(Arc::new(PendingApprover)),
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("跑起来"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);

    // 等审批请求到达（run 挂在 approve await，无后续请求）。
    let mut saw_approval = false;
    for _ in 0..200 {
        if types(&rig.emitted.lock().unwrap()).contains(&"permission_required".to_string()) {
            saw_approval = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        saw_approval,
        "审批请求应到达（事件: {:?})",
        types(&rig.emitted.lock().unwrap())
    );

    // interrupt：置位 active 令牌 + 清未决表。修复后 run-cancel 槽同步取消，
    // 桥层 select 竞速胜出 → run 收口；wait_run_ends 内置 10s 超时即回归信号。
    assert!(rig.host.cancel_run(&rig.session_id));
    let events = loop_events(rig.wait_run_ends(1).await);
    let t = types(&events);
    let last = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "interrupted", "events: {t:?}");

    // busy 表清空（run 收口 guard drop）——残留即后续提交静默排队的根因。
    assert!(
        !rig.host.busy.lock().unwrap().contains_key(&rig.session_id),
        "中断收口后 busy 表应清空"
    );
    rig.cleanup();
}

// ---- 场景 2：steering 插话 ----

#[tokio::test]
#[serial]
async fn busy_submission_routes_to_next_turn_and_consumes_in_same_run() {
    // 交互自动路由（G2，对齐 dsh inbox 分区语义）：busy 中提交一律走
    // next-turn 排队（无客户端 mode）→ 轮边界 claim_next_turn 消费开启新轮
    // （D-019 一条一轮，不跨 run 滞留）；InputQueued / journal / 注入事件同
    // id 配对。
    let rig = build_rig(
        "queue_route",
        RigSpec {
            mode: "full",
            scripts: vec![
                tool_call_events("c1", "Echo", json!({"text": "a"})),
                tool_call_events("c2", "Echo", json!({"text": "b"})),
                text_events("完成", 100, 10),
                text_events("已处理排队消息", 100, 10),
            ],
            gate_after: 2,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("主输入"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);

    // 等请求 1、请求 2 到达（请求 2 挂起在 gate，run 仍处 Turn 中）。
    rig.provider.on_request.notified().await;
    rig.provider.on_request.notified().await;

    // Turn 中提交 → Queued + InputQueued 广播（主输入不落盘、不启动新 run）。
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("排队消息"))
        .await
        .unwrap();
    assert!(matches!(outcome, StartOutcome::Queued { .. }));
    {
        let events = rig.emitted.lock().unwrap_or_else(PoisonError::into_inner);
        let v = serde_json::to_value(events.last().unwrap()).unwrap();
        assert_eq!(v["type"], "input_queued");
        assert_eq!(v["text"], "排队消息");
    }

    // 放行 gate：脚本 3 自然收口（steering 分区空，drain 不续命）→ 轮边界
    // claim_next_turn 消费排队消息开启轮 2（请求 4）→ 自然收口 → run 完成。
    // 投影口径：每 turn 投影轻载荷 turn_end，run 终态（AgentEnd）投影 run_end。
    rig.gate.notify_one();
    let events = rig.wait_run_ends(1).await;
    let t = types(&events);
    // 排队消息驱动了第 4 个 step（step_end 每步恒发 → 4 个）。
    assert_eq!(
        t.iter().filter(|x| x.as_str() == "step_end").count(),
        4,
        "排队消息应在同 run 内驱动第 4 步: {t:?}"
    );
    let idx = t
        .iter()
        .position(|x| x == "input_injected")
        .unwrap_or_else(|| {
            panic!("缺少 input_injected 事件: {t:?}");
        });
    let v = serde_json::to_value(&events[idx]).unwrap();
    assert_eq!(v["text"], "排队消息");
    // journal 成对落盘：input_queued 与 input_injected 同 id 配对，重启后
    // rebuild_queue 依据此恢复队列。
    let items = rig.bridge.items();
    assert_eq!(
        notice_id(&items, "input_queued"),
        notice_id(&items, "input_injected"),
        "queued/injected journal 同 id 配对"
    );
    // 注入 uuid 与落盘 user item 同源（排队消息文本定位）。
    let user_item = items
        .iter()
        .find(|i| {
            i.item_type == "user"
                && i.message.as_ref().is_some_and(|m| match &m.content[0] {
                    ava_harness::transcript::TranscriptBlock::Text { text } => text == "排队消息",
                    _ => false,
                })
        })
        .expect("排队消息 user item 落盘");
    assert_eq!(v["uuid"].as_str(), user_item.uuid.as_deref());
    // 终态 completed（排队消息消费并入同一 run）。
    let run_end = events
        .iter()
        .rev()
        .find(|e| matches!(e, SessionEvent::RunEnd { .. }))
        .unwrap();
    let last = serde_json::to_value(run_end).unwrap();
    assert_eq!(last["outcome"], "completed");
    rig.cleanup();
}

#[test]
#[serial]
fn take_pull_up_input_prefers_follow_up_then_steering() {
    // G3 run-end pull-up 输入裁定：follow_up 优先转 user run 主输入；steering
    // 滞留条目（通知/插话）转 meta run meta 注入段（前端不渲染为用户气泡）；
    // 空队列不拉起。排队溯源按 journaled 标记区分：空闲直投条目不产生溯源
    // （journal_ids 空 / queue_id None），busy 排队条目携带注入溯源 + journal
    // 配对 id。claim.entry_id 供外层侧表覆盖合并定位（follow_up 单条 Some，
    // steering 批量 None——通知类无覆盖字段）。
    use crate::steering::PendingMessage;

    let queue = SteeringQueue::new();
    assert!(super::take_pull_up_input(&queue).is_none());

    // 空闲直投条目（deliver 通道）：无排队溯源；条目 id 供侧表合并定位。
    let direct_id = queue.push_follow_up(PendingMessage::text("直投消息"));
    let (input, claim) = super::take_pull_up_input(&queue).unwrap();
    assert_eq!(input.source, RunSource::User);
    assert!(input.queue_id.is_none());
    assert!(claim.journal_ids.is_empty());
    assert_eq!(claim.entry_id.as_deref(), Some(direct_id.as_str()));
    assert!(queue.is_empty());

    // busy 排队条目（start_run 忙碌裁决通道）：注入溯源 + journal 配对 id。
    let queued_id = queue.push_follow_up_journaled(PendingMessage::text("排队消息"));
    let (input, claim) = super::take_pull_up_input(&queue).unwrap();
    assert_eq!(input.source, RunSource::User);
    assert_eq!(input.queue_id.as_deref(), Some(queued_id.as_str()));
    assert_eq!(claim.journal_ids, vec![queued_id.clone()]);
    assert_eq!(claim.entry_id.as_deref(), Some(queued_id.as_str()));
    assert!(queue.is_empty());

    queue.push_steering(PendingMessage::meta_text(
        "<task-notification>done</task-notification>",
    ));
    queue.push_steering(PendingMessage::meta_text(
        "<task-notification>again</task-notification>",
    ));
    let (input, claim) = super::take_pull_up_input(&queue).unwrap();
    assert_eq!(input.source, RunSource::Meta);
    assert_eq!(input.meta_contexts.len(), 1);
    assert!(input.meta_contexts[0].contains("done") && input.meta_contexts[0].contains("again"));
    assert_eq!(claim.journal_ids.len(), 2);
    assert!(claim.entry_id.is_none());
    assert!(queue.is_empty());
}

#[test]
#[serial]
fn run_source_butler_variants_as_str() {
    // butler 投递来源审计标识（设计 §5.1）：as_str 进 `turn_start.source`。
    assert_eq!(RunSource::Butler.as_str(), "butler");
    assert_eq!(RunSource::Delegated.as_str(), "delegated");
}

/// 排队提交辅助：busy 中经 `start_run` 忙碌裁决自动路由 follow_up 队列
/// （交互自动路由 G2），返回条目 id。
async fn submit_queued(rig: &Rig, text: &str) -> String {
    match rig
        .host
        .start_run(&rig.session_id, rig.run_input(text))
        .await
        .unwrap()
    {
        StartOutcome::Queued { item_id } => item_id,
        other => panic!("expected Queued, got {other:?}"),
    }
}

/// notice journal 载荷的 id 字段（queued/injected/promoted/cancelled 通用）。
fn notice_id(items: &[ava_harness::transcript::TranscriptItem], subtype: &str) -> String {
    let text = match &items
        .iter()
        .find(|i| i.subtype.as_deref() == Some(subtype))
        .unwrap_or_else(|| panic!("缺少 {subtype} notice"))
        .message
        .as_ref()
        .unwrap()
        .content[0]
    {
        ava_harness::transcript::TranscriptBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    serde_json::from_str::<Value>(&text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
#[serial]
async fn force_submit_cancels_run_then_pulls_new_turn() {
    // 设计 §三 Force：busy 中强推提交 → 原 run 取消收尾 → run 收尾（busy 清理
    // 后）宿主自动拉起新 run 消费强推输入（完整 user item 落盘；宿主弱引用经
    // register 登记，重放经 start_run 忙碌裁决观察空闲态）。
    let rig = build_rig(
        "force",
        RigSpec {
            mode: "full",
            scripts: vec![
                tool_call_events("c1", "Echo", json!({"text": "a"})),
                // 原 run 请求 2 挂 gate：取消后放行，原 run 收尾。
                text_events("被强推打断的回复", 100, 10),
                // 强推拉起的新 run 请求。
                text_events("强推输入已处理", 100, 10),
            ],
            gate_after: 2,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("主输入"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);

    // 等请求 1、请求 2 到达（请求 2 挂起在 gate，run 忙碌中）。
    rig.provider.on_request.notified().await;
    rig.provider.on_request.notified().await;

    // busy 中强推 → Forced 受理（无 InputQueued——非插话语义，无队列条目）。
    let mut forced = rig.run_input("强推输入");
    forced.force = true;
    let outcome = rig.host.start_run(&rig.session_id, forced).await.unwrap();
    assert_eq!(outcome, StartOutcome::Forced);

    // 放行挂起的请求 2：原 run 取消收尾 → 宿主拉起新 run（请求 3 消费强推输入）。
    rig.gate.notify_one();
    rig.wait_run_ends(2).await;
    // 强推输入以完整 user item 落盘（新 run 主输入，非插话注入）。
    let items = rig.bridge.items();
    assert!(
        items.iter().any(|i| {
            i.item_type == "user"
                && i.message.as_ref().is_some_and(|m| match &m.content[0] {
                    ava_harness::transcript::TranscriptBlock::Text { text } => text == "强推输入",
                    _ => false,
                })
        }),
        "强推输入应作为新 run 的 user item 落盘: {items:?}"
    );
    // 新 run 发出请求 3（强推输入进入模型上下文）。
    assert_eq!(
        rig.provider
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len(),
        3
    );
    // 终态 completed（强推新 run）；busy 随新 run 收尾清空。
    let run_end = {
        let events = rig.emitted.lock().unwrap_or_else(PoisonError::into_inner);
        events
            .iter()
            .rev()
            .find(|e| matches!(e, SessionEvent::RunEnd { .. }))
            .unwrap()
            .clone()
    };
    let last = serde_json::to_value(run_end).unwrap();
    assert_eq!(last["outcome"], "completed");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while rig.host.is_busy(&rig.session_id).is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "强推新 run 收尾后 busy 应清空"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn queued_turn_input_overrides_apply_at_turn_boundary() {
    // r3b turn 级化：busy 中排队的轮输入携带覆盖字段（temperature / agent_prompt）
    // → 轮边界 claim_next_turn 按 id 合并刷新覆盖槽 → 下一请求按参数面覆写
    // 下发（temperature），agent_prompt 偏离触发「分节 1 插值 + 缓存尾部」
    // 重组合（系统提示词替换分节 1、保留装配期尾部）。
    let rig = build_rig(
        "turn_override",
        RigSpec {
            mode: "full",
            scripts: vec![
                text_events("第一轮回复", 100, 10),
                text_events("第二轮回复", 100, 10),
            ],
            gate_after: 1,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("主输入"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);

    // 请求 1 挂 gate（run 忙碌中）：排队携带覆盖字段的轮输入。
    rig.provider.on_request.notified().await;
    let mut follow_up = rig.run_input("排队消息");
    follow_up.temperature = Some(0.9);
    follow_up.agent_prompt = Some("NEW AGENT".into());
    let outcome = rig
        .host
        .start_run(&rig.session_id, follow_up)
        .await
        .unwrap();
    assert!(matches!(outcome, StartOutcome::Queued { .. }));

    // 放行 gate：轮边界消费排队消息开新轮（请求 2）。
    rig.gate.notify_one();
    rig.wait_run_ends(1).await;
    let requests = rig
        .provider
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(requests.len(), 2, "排队消息应在同 run 内驱动请求 2");
    // 请求 1：装配期默认参数（无覆盖）+ 默认提示词。
    assert_eq!(requests[0].temperature, None);
    let sys0 = requests[0].system.as_deref().unwrap();
    assert!(
        !sys0.starts_with("NEW AGENT"),
        "请求 1 应为默认提示词: {sys0}"
    );
    // 请求 2：温度覆写生效 + agent_prompt 重组合（分节 1 插值 + 尾部缓存）。
    assert_eq!(requests[1].temperature, Some(0.9));
    let sys1 = requests[1].system.as_deref().unwrap();
    assert!(
        sys1.starts_with("NEW AGENT"),
        "请求 2 应以新 agent 提示词开头: {sys1}"
    );
    assert!(
        sys1.contains("## File References"),
        "请求 2 应保留装配期尾部分节: {sys1}"
    );
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn resident_meta_notice_reaches_prompt() {
    // 回归（冒烟用例 1/4 缺陷）：空闲唤醒通知以 meta run 开轮——`build_run_scope`
    // 对 meta run 不注入主输入 `content`（prompts 仅由 `meta_contexts` 构造），
    // 通知文本放 `content` 会被静默丢弃（不进 prompt、不落盘，冒烟实测丢失）。
    // 修复后文本并入 `meta_contexts`：经 start_run 空闲分支 deliver → 外层
    // claim 侧表合并恢复 source=Meta + meta_contexts → 装配注入请求（meta
    // user 消息）并落盘，前端不渲染为用户气泡。
    let notice = "<task-notification>bash-42 已完成（退出码 0）</task-notification>";
    let rig = build_rig(
        "meta_notice",
        RigSpec {
            mode: "full",
            scripts: vec![text_events("收到通知", 10, 5)],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let input = RunInput {
        meta_contexts: vec![notice.into()],
        source: RunSource::Meta,
        tool_search_mode: ToolSearchMode::Off,
        ..RunInput::default()
    };
    let outcome = rig.host.start_run(&rig.session_id, input).await.unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    rig.wait_run_ends(1).await;

    // 通知文本进模型请求（meta user 消息，system-reminder 包裹后含原文）。
    let requests = rig
        .provider
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(requests.len(), 1);
    let in_prompt = requests[0].messages.iter().any(|m| {
        m.content
            .iter()
            .any(|b| matches!(b, InputContentBlock::Text { text } if text.contains(notice)))
    });
    assert!(in_prompt, "通知文本应进模型请求");

    // 通知以 meta user item 落盘（可追溯；普通主输入 user item 不存在）。
    let items = rig.bridge.items();
    let notice_items = items
        .iter()
        .filter(|i| {
            i.item_type == "user"
                && i.message.as_ref().is_some_and(|m| {
                    m.content.iter().any(|b| {
                        matches!(
                            b,
                            ava_harness::transcript::TranscriptBlock::Text { text }
                                if text.contains(notice)
                        )
                    })
                })
        })
        .count();
    assert_eq!(notice_items, 1, "通知应以 meta user item 落盘");
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn queued_entries_survive_rebuild_from_online_journal() {
    // b4 恢复契约：在线路径 journal（queued/updated/cancelled）→ `rebuild_queue`
    // 重放恢复队列。run 中止（keepInbox 保留条目，中止不触发续跑消费），重建
    // 队列应与重启前内存队列一致——journal 是重启恢复的唯一事实源。
    let rig = build_rig(
        "rebuild",
        RigSpec {
            mode: "full",
            scripts: vec![
                // 两段均为工具批次：请求 1 后不收口（保持忙碌）；请求 2 挂 gate，
                // cancel_run 后放行 → 批次检查点 Aborted（中止不 poll 队列消费）。
                tool_call_events("c1", "Echo", json!({"text": "a"})),
                tool_call_events("c2", "Echo", json!({"text": "b"})),
            ],
            gate_after: 2,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("主输入"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    rig.provider.on_request.notified().await;
    rig.provider.on_request.notified().await;

    // 忙碌中：入队两条 follow_up；编辑其一（journal updated）、撤回另一条
    //（journal cancelled）。队列操作 + journal 落盘对齐 runtime 路由步骤。
    let keep_id = submit_queued(&rig, "要保留的排队").await;
    let drop_id = submit_queued(&rig, "要撤回的排队").await;
    let queue = rig
        .host
        .handle(&rig.session_id)
        .unwrap()
        .steering
        .clone()
        .unwrap();
    let edited = crate::steering::PendingMessage::text("编辑后的排队保留");
    assert!(queue.edit(&keep_id, edited.clone()));
    super::queue_journal::record_updated(&rig.bridge, &keep_id, &edited);
    assert!(queue.cancel(&drop_id));
    super::queue_journal::record_cancelled(&rig.bridge, &drop_id);

    // 中止 run（keepInbox）：放行挂起请求 → 批次检查点 Aborted 收尾，队列不动。
    assert!(rig.host.cancel_run(&rig.session_id));
    rig.gate.notify_one();
    rig.wait_run_ends(1).await;

    // 重放恢复：在线 journal → rebuild，仅剩编辑后的条目（撤回已移除、
    // steering 通道为空）。
    let rebuilt = super::queue_journal::rebuild_queue(&rig.bridge.items());
    let steering = rebuilt.take_steering();
    assert!(steering.is_empty(), "不应有 steering 条目: {steering:?}");
    let follow_up: Vec<String> = rebuilt
        .take_follow_up()
        .into_iter()
        .map(|m| match m {
            AgentMessage::User(u) => crate::steering::blocks_text(&u.content),
            other => panic!("意外的非 user 消息: {other:?}"),
        })
        .collect();
    assert_eq!(follow_up, vec!["编辑后的排队保留".to_string()]);
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn promoted_queue_entry_consumes_as_steering_in_same_run() {
    // D2 提升链路：queue 提交 → promote（follow_up → steering + journal）→
    // 轮末 poll 以插话语义消费（当轮注入，不等 run 结束）。
    let rig = build_rig(
        "promote",
        RigSpec {
            mode: "full",
            scripts: vec![
                tool_call_events("c1", "Echo", json!({"text": "a"})),
                text_events("第一轮完成", 100, 10),
                text_events("插话已处理", 100, 10),
            ],
            gate_after: 1,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("主输入"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    rig.provider.on_request.notified().await;

    // Turn 中 queue 提交 → 提升（对齐 runtime.promote_steering 的队列迁移 +
    // journal 步骤；InputQueued 事件重发由 runtime 层薄壳承载）。
    let queued_id = submit_queued(&rig, "排队消息").await;
    let queue = rig
        .host
        .handle(&rig.session_id)
        .unwrap()
        .steering
        .clone()
        .unwrap();
    let message = queue.promote(&queued_id).expect("排队条目应可提升");
    super::queue_journal::record_promoted(&rig.bridge, &queued_id);
    assert_eq!(message.text_of(), "排队消息");

    // 放行：工具轮 → 轮末 poll 消费 steering → 请求 2 前注入（当轮）。
    rig.gate.notify_one();
    let events = rig.wait_run_ends(1).await;
    let t = types(&loop_events(events.clone()));
    let idx = t
        .iter()
        .position(|x| x == "input_injected")
        .unwrap_or_else(|| panic!("缺少 input_injected 事件: {t:?}"));
    let v = serde_json::to_value(&loop_events(events.clone())[idx]).unwrap();
    assert_eq!(v["id"], queued_id, "提升不改 id（前端幂等键稳定）");
    assert_eq!(v["text"], "排队消息");
    // journal 三事件同 id：queued → promoted → injected。
    let items = rig.bridge.items();
    assert_eq!(notice_id(&items, "input_queued"), queued_id);
    assert_eq!(notice_id(&items, "input_queued_promoted"), queued_id);
    assert_eq!(notice_id(&items, "input_injected"), queued_id);
    // 终态 completed。
    let run_end = events
        .iter()
        .rev()
        .find(|e| matches!(e, SessionEvent::RunEnd { .. }))
        .unwrap();
    let last = serde_json::to_value(run_end).unwrap();
    assert_eq!(last["outcome"], "completed");
    rig.cleanup();
}

// ---- 场景 3：子代理 Worker ----

#[tokio::test]
#[serial]
async fn worker_tool_synthesizes_started_and_task_created() {
    let rig = build_rig(
        "subagent",
        RigSpec {
            mode: "manual",
            scripts: vec![
                tool_call_events("c1", "Worker", json!({"prompt": "查资料"})),
                text_events("已派发", 100, 10),
                // 第 3 个脚本：worker 完成通知经常驻 driver 拉起 meta run 消费
                // （常驻语义：通知投递唤醒空闲 driver），响应该请求避免
                // script exhausted 错误终态。
                text_events("收到", 50, 5),
            ],
            gate_after: 0,
            subagent: true,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    rig.host
        .start_run(&rig.session_id, rig.run_input("派个任务"))
        .await
        .unwrap();
    let events = rig.wait_run_ends(1).await;

    // 子代理合成：Started（ToolExecutionStart 边界识别）+ TaskCreated（Worker
    // presentation 声明）。子 run 进行中的 Progress 合成事件不属于本断言面，
    // 过滤后校验相对序。
    let sub: Vec<SessionEvent> = {
        let all = rig
            .sub_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        all.iter()
            .filter(|e| {
                matches!(
                    e,
                    SessionEvent::SubagentStarted { .. } | SessionEvent::TaskCreated { .. }
                )
            })
            .cloned()
            .collect()
    };
    assert!(
        matches!(&sub[..], [SessionEvent::SubagentStarted { label }, SessionEvent::TaskCreated { kind, .. }]
            if label == "Worker" && kind == "worker"),
        "sub events: {sub:?}"
    );
    // 等后台 worker 收尾，避免 cleanup 与子 run 写盘竞态。
    let task_id = match &sub[1] {
        SessionEvent::TaskCreated { task_id, .. } => task_id.clone(),
        other => panic!("expected TaskCreated, got {other:?}"),
    };
    rig.wait_worker_done(&task_id).await;
    // worker 完成通知经常驻 driver 拉起 meta run 消费（常驻语义：通知投递
    // 唤醒空闲 driver）。等通知 run 收尾，避免 cleanup 与其写盘竞态。
    rig.wait_run_ends(2).await;

    // 主 run 事件：Worker 低风险 manual 免审批直执行，终态 completed。取第一
    // 个 RunEnd（主 run）——通知 meta run 的 RunEnd 在后，不参与本断言。
    let t = types(&events);
    assert!(t.contains(&"tool_end".to_string()));
    let run_end = events
        .iter()
        .find(|e| matches!(e, SessionEvent::RunEnd { .. }))
        .unwrap();
    let last = serde_json::to_value(run_end).unwrap();
    assert_eq!(last["outcome"], "completed");
    rig.cleanup();
}

// ---- 场景 4：自动压缩 ----

#[tokio::test]
#[serial]
async fn auto_compaction_folds_view_and_persists_notice() {
    let rig = build_rig(
        "compact",
        RigSpec {
            mode: "full",
            scripts: vec![
                // input 实测抬高 usage 锚点（meter 投影 = 实测锚点 + 账面增量，
                // 锚点实测已含 overhead 故投影不再另加；post = overhead + 新视图
                // 估算）——锚点须显著大于装配 overhead 才有 pre > post 断言余量。
                text_events(&"回复".repeat(1000), 20_000, 20),
                text_events("回复", 500, 20),
            ],
            gate_after: 0,
            subagent: false,
            compaction: Some(CompactionConfig {
                threshold_override: Some(1),
                // 保留窗语义：窗口覆盖 20K → retain = 3_200，次轮保留窗走查在
                // 超大 prompt（≈3.4Kt）处成型（cutoff=2）；min_fold 下调至 1K
                // 放行 [user, 长回复] ≈2.5Kt 折叠区间（默认 10K 会拒绝）。
                window_override: Some(20_000),
                min_fold_tokens: 1_000,
                model: "model-e2e".into(),
                ..CompactionConfig::default()
            }),
            models: Vec::new(),
            approver: None,
        },
    )
    .await;
    let strategy = rig.strategy.clone().unwrap();
    // 首轮正常收尾（唯一 user 装不进保留窗走查 → 零缩减 Start/End 对）；
    // 次轮长输入触发 auto：保留窗走查在超大 prompt（≥ retain 3_200）处成型，
    // 折叠 [user, 长回复]（≈2.5Kt ≥ min_fold 1K），当前任务 prompt 保留在视图内。
    // pre（meter 投影 = 实测锚点 + 账面增量）> post（overhead + 新视图估算）：
    // 两口径均含 overhead（锚点实测含、post 显式加），锚点抬高留足断言余量。
    rig.host
        .start_run(&rig.session_id, rig.run_input("跑起来"))
        .await
        .unwrap();
    rig.wait_run_ends(1).await;
    rig.host
        .start_run(&rig.session_id, rig.run_input(&"跑起来".repeat(900)))
        .await
        .unwrap();
    let events = rig.wait_run_ends(2).await;
    let t = types(&events);

    // 次轮请求前压缩（user 落盘/turn_start 之后）：Start(auto) → Summary → End(auto)。
    assert!(
        t.windows(3)
            .any(|w| w == ["compaction_start", "compaction_summary", "compaction_end"]),
        "events: {t:?}"
    );
    // 定位压缩 summary 事件（uuid 与 compacted notice 落盘同源）。
    let v = serde_json::to_value(
        events
            .iter()
            .find(|e| {
                let v = serde_json::to_value(e).unwrap();
                v["type"] == "compaction_summary"
            })
            .unwrap_or_else(|| panic!("无 compaction_summary: {t:?}")),
    )
    .unwrap();
    assert_eq!(v["text"], "[compacted] 2 条消息");
    // summary uuid 与落盘 notice item 同源（persist 返回 uuid 随 summary 下发）。
    let notice_uuid = v["uuid"].as_str().unwrap().to_string();
    let items = rig.bridge.items();
    assert!(
        items
            .iter()
            .any(|i| i.uuid.as_deref() == Some(notice_uuid.as_str())),
        "notice 未落盘: {items:?}"
    );
    // 定位次轮压缩事件窗口（首轮阈值=1 门控空转，为零缩减 Start/End 对）。
    let win = t
        .windows(3)
        .position(|w| w == ["compaction_start", "compaction_summary", "compaction_end"])
        .expect("压缩事件窗口");
    let v = serde_json::to_value(&events[win]).unwrap();
    assert_eq!(v["source"], "auto");
    let v = serde_json::to_value(&events[win + 2]).unwrap();
    assert!(
        v["pre_compact_tokens"].as_u64().unwrap() > v["post_compact_tokens"].as_u64().unwrap(),
        "pre 应大于 post: {v}"
    );
    // 次轮请求视图以压缩摘要 user 开头、当前任务 user 收尾（边界模型：持久上下文不动）。
    let reqs = rig
        .provider
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 2);
    assert!(
        serde_json::to_value(&reqs[1].messages[0])
            .unwrap()
            .to_string()
            .contains("compacted"),
        "次轮首条请求消息应为压缩摘要: {first:?}",
        first = reqs[1].messages[0]
    );
    assert_eq!(reqs[1].messages.len(), 2, "视图 = [摘要, 当前任务 user]");
    drop(reqs);
    // F 单一出口：assistant usage 后 meter 有实测锚点，投影 = 实测 prompt +
    // 账面增量（显示与门控同源一个数，不再取大）。
    let usage = strategy.measure().unwrap();
    assert!(usage.used_tokens >= 500, "投影应含实测锚点: {usage:?}");
    // 终态 completed。
    let last = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "completed");
    rig.cleanup();
}

// ---- 场景 5：reactive 自愈 ----

#[tokio::test]
#[serial]
async fn reactive_self_heal_recovers_from_prompt_too_long() {
    let rig = build_rig(
        "reactive",
        RigSpec {
            mode: "full",
            scripts: vec![
                vec![StreamEvent::Error {
                    message: "prompt is too long: 210000 tokens > 200000 maximum".into(),
                }],
                text_events("自愈完成", 300, 15),
            ],
            gate_after: 0,
            subagent: false,
            // 默认派生阈值：正常视图不触发 auto，压缩只走 reactive 错误路径。
            compaction: Some(CompactionConfig {
                model: "model-e2e".into(),
                ..CompactionConfig::default()
            }),
            models: Vec::new(),
            approver: None,
        },
    )
    .await;
    let strategy = rig.strategy.clone().unwrap();
    rig.host
        .start_run(&rig.session_id, rig.run_input("跑起来"))
        .await
        .unwrap();
    // 单终态（M4 静默自愈轮级合并：首段 prompt_too_long 不发终态，续跑成功
    // 即 completed）。
    let events = rig.wait_run_ends(1).await;
    let t = types(&events);

    let run_ends: Vec<Value> = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::RunEnd { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert_eq!(run_ends.len(), 1, "events: {t:?}");
    assert_eq!(run_ends[0]["outcome"], "completed");
    assert_eq!(run_ends[0]["iterations"], 1, "续跑单轮文本迭代");

    // 自愈压缩事件（manual 源，compact_now）：Start → Summary → End。
    assert!(
        t.windows(3)
            .any(|w| w == ["compaction_start", "compaction_summary", "compaction_end"]),
        "events: {t:?}"
    );
    let start = &events[t.iter().position(|x| x == "compaction_start").unwrap()];
    let v = serde_json::to_value(start).unwrap();
    assert_eq!(v["source"], "manual");

    // 窗口覆盖自愈：错误报文 200000 → measure 分母直通。投影 = 实测锚点 +
    // 账面增量（F 单一出口，不取大）。
    let usage = strategy.measure().unwrap();
    assert!(usage.used_tokens >= 300, "投影应含实测锚点: {usage:?}");
    assert_eq!(usage.max_tokens, 200_000);

    // 请求对照：首请求全量视图（未触发 auto），续跑请求以压缩摘要开头。
    let reqs = rig
        .provider
        .requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 2);
    assert!(
        !serde_json::to_value(&reqs[0].messages[0])
            .unwrap()
            .to_string()
            .contains("compacted"),
        "首请求不应含摘要"
    );
    assert!(
        serde_json::to_value(&reqs[1].messages[0])
            .unwrap()
            .to_string()
            .contains("compacted"),
        "续跑请求应以压缩摘要开头"
    );
    drop(reqs);

    // 落盘：user + notice(compacted) + assistant(final) + result(completed)；
    // 阶段 B 起窗口契约 notice（request_context）伴随每请求落盘，
    // M2 起自愈审计 notice（window_override）伴随自愈落盘，F 起 meter 观测投影
    // notice（surface_event）伴随锚点落盘，§6.5 压缩 bracket notice
    //（compaction_start/compaction_end，隐藏审计）伴随压缩落盘，过滤后断言主序列。
    let items = rig.bridge.items();
    let main_items: Vec<_> = items
        .iter()
        .filter(|i| {
            !matches!(
                i.subtype.as_deref(),
                Some("request_context")
                    | Some("window_override")
                    | Some("surface_event")
                    | Some("compaction_start")
                    | Some("compaction_end")
            )
        })
        .collect();
    let item_types: Vec<&str> = main_items.iter().map(|i| i.item_type.as_str()).collect();
    assert_eq!(
        item_types,
        vec!["user", "notice", "assistant", "result"],
        "items: {main_items:?}"
    );
    assert_eq!(main_items[3].result.as_deref(), Some("completed"));
    // M2 自愈审计落盘：末条 window_override notice 回放真值窗口（重启连续性）。
    let override_record = items
        .iter()
        .rev()
        .find(|i| i.subtype.as_deref() == Some("window_override"))
        .expect("自愈审计 notice 应落盘");
    let payload: Value = match override_record
        .message
        .as_ref()
        .unwrap()
        .content
        .first()
        .unwrap()
    {
        ava_harness::transcript::TranscriptBlock::Text { text } => {
            serde_json::from_str(text).unwrap()
        }
        other => panic!("window_override payload 应为文本块: {other:?}"),
    };
    assert_eq!(payload["window"], 200_000);
    rig.cleanup();
}

// ---- 场景 6：run 内 panic 兜底 ----

#[tokio::test]
#[serial]
async fn panic_in_tool_cleans_busy_and_emits_model_error_terminal() {
    let rig = build_rig(
        "panic",
        RigSpec {
            mode: "full",
            scripts: vec![tool_call_events("c1", "Echo", json!({"text": "panic-now"}))],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("触发 panic"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    let events = rig.wait_run_ends(1).await;

    // 终态：合成错误进流 → turn_end(reason=error) → run_end(outcome=model_error)，
    // 前端据此解锁运行态。
    let turn_end = events
        .iter()
        .find_map(|e| match e {
            SessionEvent::TurnEnd { reason, .. } => Some(*reason),
            _ => None,
        })
        .expect("turn_end 已达");
    assert!(matches!(turn_end, ava_harness::TurnReason::Error));
    let run_end = events
        .iter()
        .find_map(|e| match e {
            SessionEvent::RunEnd { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .expect("run_end 已达");
    assert_eq!(run_end, "model_error");
    let t = types(&events);
    assert!(
        t.windows(2).any(|w| w == ["turn_end", "run_end"]),
        "应含 turn_end → run_end: {t:?}"
    );

    // 清理兜底：忙碌表已移除、活跃令牌已清空（cancel_run 无活跃 run 可取消）。
    assert!(rig.host.is_busy(&rig.session_id).is_none());
    assert!(!rig.host.cancel_run(&rig.session_id));
    rig.cleanup();
}

// ---- 场景 6：流式工具参数生成事件 ----

/// 流式工具调用脚本段：ToolUse 块（参数为空）+ 两段 InputJsonDelta，
/// 模拟 LLM 流式生成 tool_use 参数（WriteFile 大参数场景的事件形态）。
fn streaming_tool_call_events(id: &str, name: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::MessageStart,
        StreamEvent::ContentBlockStart {
            index: 0,
            block: ContentBlock::ToolUse {
                id: id.into(),
                name: name.into(),
                input: json!({}),
            },
        },
        StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::InputJsonDelta {
                partial_json: r#"{"text":"第一段参数""#.into(),
            },
        },
        StreamEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::InputJsonDelta {
                partial_json: r#","tail":"末尾预览内容"}"#.into(),
            },
        },
        StreamEvent::ContentBlockStop { index: 0 },
        StreamEvent::MessageDelta {
            usage: Some(Usage {
                input_tokens: 50,
                output_tokens: 10,
                ..Usage::default()
            }),
            stop_reason: Some("tool_use".into()),
        },
        StreamEvent::MessageStop,
    ]
}

#[tokio::test]
#[serial]
async fn tool_call_streaming_emits_params_events_before_execution() {
    let rig = build_rig(
        "toolstream",
        RigSpec {
            mode: "full",
            scripts: vec![
                streaming_tool_call_events("c1", "Echo"),
                text_events("好的", 100, 10),
            ],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let outcome = rig
        .host
        .start_run(&rig.session_id, rig.run_input("流式工具参数"))
        .await
        .unwrap();
    assert_eq!(outcome, StartOutcome::Started);
    let events = rig.wait_run_ends(1).await;
    let t = types(&events);

    // 发射序：tool_call_start 先于全部 tool_call_delta，先于 tool_start
    //（执行期）；参数生成期不与执行事件交错。
    let pos = |ty: &str| {
        t.iter()
            .position(|x| x == ty)
            .unwrap_or_else(|| panic!("缺少事件 {ty}: {t:?}"))
    };
    assert!(
        pos("tool_call_start") < pos("tool_call_delta"),
        "events: {t:?}"
    );
    let delta_count = t.iter().filter(|x| x.as_str() == "tool_call_delta").count();
    assert_eq!(
        delta_count, 2,
        "两段 InputJsonDelta → 两个 delta 事件: {t:?}"
    );
    let last_delta = t.iter().rposition(|x| x == "tool_call_delta").unwrap();
    assert!(
        last_delta < pos("tool_start"),
        "参数生成完才进入执行: {t:?}"
    );
    assert!(pos("tool_start") < pos("tool_end"), "events: {t:?}");

    // 载荷：call_id / name 贯通；chars 按调用累计；delta 为本条 partial JSON
    // 增量原样透传（对齐 pi toolcall_delta / dsh tool-call-delta）。
    let started = &events[pos("tool_call_start")];
    let sv = serde_json::to_value(started).unwrap();
    assert_eq!(sv["call_id"], "c1");
    assert_eq!(sv["name"], "Echo");
    let first = r#"{"text":"第一段参数""#;
    let second = r#","tail":"末尾预览内容"}"#;
    let deltas: Vec<Value> = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::ToolCallDelta { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert_eq!(deltas[0]["call_id"], "c1");
    assert_eq!(deltas[0]["chars"], first.chars().count() as u64);
    assert_eq!(deltas[0]["delta"], first);
    assert_eq!(
        deltas[1]["chars"],
        (first.chars().count() + second.chars().count()) as u64
    );
    assert_eq!(deltas[1]["delta"], second);
    // tool_start 同源 call_id（前端按 call_id 复用流式行）。
    let ts = serde_json::to_value(&events[pos("tool_start")]).unwrap();
    assert_eq!(ts["call_id"], "c1");
    // 单一投影：终态 item 落盘即经与 reload 同源的 item_to_message 投影，
    // 以 message_upserted 下发——两轮共 4 条（user → assistant[工具轮，正文空]
    // → tool → assistant[文本轮]），id 与事件 uuid 同源，tool 载荷
    // tool_status/tool_args 齐备（与历史回读一致）。
    let upserts: Vec<Value> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Message { .. } => Some(serde_json::to_value(e).unwrap()),
            _ => None,
        })
        .collect();
    let roles: Vec<&str> = upserts
        .iter()
        .map(|u| u["message"]["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        vec!["user", "assistant", "tool", "assistant"],
        "upserts: {upserts:?}"
    );
    assert_eq!(upserts[0]["type"], "message_upserted");
    assert_eq!(upserts[0]["message"]["content"], "流式工具参数");
    let am_uuids: Vec<Value> = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::AssistantMessage { .. }))
        .map(|e| serde_json::to_value(e).unwrap()["uuid"].clone())
        .collect();
    assert_eq!(upserts[1]["message"]["id"], am_uuids[0]);
    assert_eq!(upserts[1]["message"]["content"], json!(""));
    let tf = serde_json::to_value(&events[pos("tool_end")]).unwrap();
    assert_eq!(upserts[2]["message"]["id"], tf["uuid"]);
    assert_eq!(upserts[2]["message"]["tool_name"], "Echo");
    assert_eq!(upserts[2]["message"]["tool_status"], "success");
    assert_eq!(upserts[2]["message"]["tool_args"]["text"], "第一段参数");
    assert_eq!(upserts[3]["message"]["id"], am_uuids[1]);
    assert_eq!(upserts[3]["message"]["content"], "好的");
    // 终态正常：流式路径不改变 run 语义。
    let last = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "completed");
    rig.cleanup();
}

/// 常驻 driver 自愈（诊断 D2）：driver 取消收口散场（residents 表仍有项）后，
/// `ensure_resident` 应弃旧重建新 resident（新令牌、存活）。
#[tokio::test]
#[serial]
async fn ensure_resident_rebuilds_after_driver_exit() {
    let rig = build_rig(
        "resident_heal",
        RigSpec {
            mode: "full",
            scripts: vec![],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let r1 = rig
        .host
        .ensure_resident(&rig.session_id)
        .expect("facade_deps 已注入，应可构造 resident");
    assert!(!r1.is_dead(), "新构造的 driver 应存活");
    // 取消令牌 → drive_cycles 收口散场（诊断 D2 形态：driver 已退出但
    // residents 表仍留项，此前命中即返回、永不重建）。
    r1.cancel();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !r1.is_dead() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "取消后 driver 应收口并置 is_dead"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let r2 = rig
        .host
        .ensure_resident(&rig.session_id)
        .expect("散场后应重建 resident");
    assert!(
        !Arc::ptr_eq(&r1, &r2),
        "散场后 ensure_resident 应重建新实例"
    );
    assert!(!r2.is_dead(), "重建后新 driver 应存活");
    rig.cleanup();
}

/// 常驻 driver 自愈（诊断 D1）：句柄同 id 覆盖换新 steering 队列实例（
/// `get_or_load_handle` 竞态形态）后，`ensure_resident` 应检测 inbox 与句柄
/// 队列分离并重建绑定新队列，排队条目不滞留旧实例。
#[tokio::test]
#[serial]
async fn ensure_resident_rebuilds_on_handle_queue_divergence() {
    let rig = build_rig(
        "resident_diverge",
        RigSpec {
            mode: "full",
            scripts: vec![],
            gate_after: 0,
            subagent: false,
            models: Vec::new(),
            approver: None,
            compaction: None,
        },
    )
    .await;
    let sid = rig.session_id.clone();
    let r1 = rig.host.ensure_resident(&sid).expect("resident 应可构造");

    // 同 id 重建句柄（新 transcript 实例 → journal 重放出全新 steering 队列
    // 实例）并覆盖注册。
    let store = ava_harness::transcript::SessionStore::new(&rig.data_dir, &rig.ws).unwrap();
    let transcript = Arc::new(Mutex::new(
        ava_harness::transcript::Session::open_or_start(
            &store.store_dir,
            &store.workspace_root,
            &sid,
        )
        .unwrap(),
    ));
    let handle2 = SessionRunHost::build_handle(RigHandleDeps {
        data_dir: rig.data_dir.clone(),
        router: Arc::clone(&rig.host.handle(&sid).unwrap().deps.router),
        ws: rig.ws.clone(),
        session_id: sid.clone(),
        mode: "full",
        subagent: None,
        transcript,
        compaction: None,
        approver: None,
    });
    let q2 = handle2.steering.clone().expect("句柄必带 steering 队列");
    SessionRunHost::register(&rig.host, Arc::new(handle2));

    let r2 = rig.host.ensure_resident(&sid).expect("应重建 resident");
    assert!(
        !Arc::ptr_eq(&r1.inbox, &q2),
        "旧 resident inbox 与新句柄队列应为不同实例（构造出分离）"
    );
    assert!(
        Arc::ptr_eq(&r2.inbox, &q2),
        "重建后 resident 应绑定新句柄的 steering 队列实例"
    );
    assert!(!r2.is_dead(), "重建后新 driver 应存活");
    rig.cleanup();
}

// ---------------------------------------------------------------------------
// 窗口契约：模型切换 → 登记变更 → 反扫恢复（B1 roadmap 边界集成）
// ---------------------------------------------------------------------------

/// transcript 内 `request_context` notice 落盘记录（落盘序）。
fn request_context_records(rig: &Rig) -> Vec<crate::window_contract::RequestContextRecord> {
    let store = ava_harness::transcript::SessionStore::new(&rig.data_dir, &rig.ws).unwrap();
    let path = store.store_dir.join(format!("{}.jsonl", rig.session_id));
    ava_harness::transcript::read_items(&path)
        .unwrap()
        .into_iter()
        .filter(|it| it.item_type == "notice" && it.subtype.as_deref() == Some("request_context"))
        .filter_map(|it| {
            it.message.and_then(|m| {
                m.content.iter().find_map(|b| match b {
                    ava_harness::transcript::TranscriptBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
            })
        })
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect()
}

/// 完整收口场景：显式窗口（caps.context_window_input）下
/// 默认模型登记 → 切换登记变更 → 切回登记变更 → 同窗去重 →
/// 重启反扫恢复（`restore_window_seed`）把 pre-first-run 分母拉回登记真值。
#[tokio::test]
#[serial]
async fn window_contract_model_switch_register_and_restore() {
    let rig = build_rig(
        "wincontract",
        RigSpec {
            mode: "full",
            // 4 个 run 各一段文本回复（无工具轮；gate 不挂）。
            scripts: (0..4)
                .map(|i| text_events(&format!("回复 {i}"), 100, 5))
                .collect(),
            gate_after: 0,
            subagent: false,
            compaction: Some(CompactionConfig {
                // 不设 window_override（会盖掉登记窗口）；model = 默认裸名：
                // measure() 分母绑定 config.model 的种子（B1 消费点收敛语义）。
                model: "model-e2e".into(),
                ..CompactionConfig::default()
            }),
            // 显式 caps 注入：model-e2e → 100K，model-b → 50K。
            models: vec![("model-e2e", 100_000), ("model-b", 50_000)],
            approver: None,
        },
    )
    .await;
    let run = |sid: &str, input: RunInput| {
        let host = Arc::clone(&rig.host);
        let sid = sid.to_string();
        async move { host.start_run(&sid, input).await }
    };

    // run1 默认 model-e2e：run 级种子（显式 100K）+ 请求级登记 → notice1。
    run(&rig.session_id, rig.run_input("第 1 轮"))
        .await
        .unwrap();
    rig.wait_run_ends(1).await;
    // run2 切换 model-b（显式 50K）：登记变更 → notice2。
    let mut input2 = rig.run_input("第 2 轮");
    input2.model = Some("prov-e2e:model-b".into());
    run(&rig.session_id, input2).await.unwrap();
    rig.wait_run_ends(2).await;
    // run3 切回默认：登记变更（上次为 model-b）→ notice3。
    run(&rig.session_id, rig.run_input("第 3 轮"))
        .await
        .unwrap();
    rig.wait_run_ends(3).await;
    // run4 继续默认：同 (provider, model, window, source) 去重 → 无 notice4。
    run(&rig.session_id, rig.run_input("第 4 轮"))
        .await
        .unwrap();
    rig.wait_run_ends(4).await;

    let records = request_context_records(&rig);
    let brief = |r: &crate::window_contract::RequestContextRecord| {
        format!(
            "{}/{}/{}/{}",
            r.provider,
            r.model,
            r.context_window,
            r.source.as_str()
        )
    };
    assert_eq!(
        records.len(),
        3,
        "登记序列应恰为 3 条（切换×2 + 切回×1），去重无冗余：{:?}",
        records.iter().map(&brief).collect::<Vec<_>>()
    );
    for r in &records {
        assert_eq!(
            r.provider,
            "prov-e2e",
            "登记 provider 应为装配命中名：{}",
            brief(r)
        );
    }
    assert_eq!(records[0].model, "model-e2e");
    assert_eq!(records[0].context_window, 100_000);
    assert!(
        matches!(
            records[0].source,
            crate::window_contract::WindowSource::Explicit
        ),
        "显式 caps 命中应登记 Explicit 来源，而非静态表/默认兜底"
    );
    assert_eq!(records[1].model, "model-b");
    assert_eq!(
        records[1].context_window, 50_000,
        "切换模型分母应即时随生效模型登记"
    );
    assert_eq!(records[2].model, "model-e2e");
    assert_eq!(
        records[2].context_window, 100_000,
        "切回默认模型应再次登记变更"
    );

    // 读侧单一出口：measure() 分母绑定 config.model（默认 model-e2e）的种子 =
    // run 级种子写入的显式 100K（per-run 模型覆盖不改变默认模型分母口径）。
    let m = rig
        .strategy
        .as_ref()
        .unwrap()
        .measure()
        .expect("登记后 measure 应可用");
    assert_eq!(m.max_tokens, 100_000);

    // 重启连续性：新策略实例（模拟进程重启后重装配）+ 生产反扫恢复
    // restore_window_seed → 以末条登记（model-e2e/100K/explicit）覆盖装配
    // 解析 → pre-first-run 分母恢复登记真值。分母探针用 register_window：
    // measure() 三态下恢复实例无锚点无账面为 None（诚实渲染未知，numerator
    // 由恢复重放另行补记）；种子命中则登记走登记真值，反扫缺失则回退
    // 静态表/默认（200K/default）且二次登记被去重为 None。
    let broadcast: SessionBroadcast = {
        let emitted = Arc::clone(&rig.emitted);
        Arc::new(move |_: &str, _: &SessionEvent| {
            emitted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        })
    };
    let restored = Arc::new(build_strategy(
        &rig.session_id,
        Arc::clone(&rig.transcript),
        CompactionSetup {
            config: CompactionConfig {
                model: "model-e2e".into(),
                ..CompactionConfig::default()
            },
            summarizer: Arc::new(E2eSummarizer),
            overhead_tokens: 0,
            ws_root: rig.ws.clone(),
        },
        &broadcast,
        CancellationToken::new(),
        None,
    ));
    let before = restored
        .register_window("prov-e2e", "model-e2e")
        .map(|reg| {
            format!(
                "{}/{}",
                reg.context.context_window,
                reg.context.source.as_str()
            )
        });
    crate::sessions::handle_assembly::restore_window_seed(&rig.transcript, &restored, "model-e2e");
    let record = restored
        .register_window("prov-e2e", "model-e2e")
        .expect("反扫恢复后登记应可解析（去重为 None 即恢复种子缺失）")
        .context;
    assert_eq!(
        record.context_window, 100_000,
        "反扫恢复应把 pre-first-run 分母拉回登记真值（恢复前 = {before:?}）"
    );
    assert!(
        matches!(
            record.source,
            crate::window_contract::WindowSource::Explicit
        ),
        "恢复种子应保留登记来源（显式 caps），而非回退静态表/默认"
    );
    rig.cleanup();
}
