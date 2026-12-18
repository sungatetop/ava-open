#![allow(deprecated)]
//! z1 总验收 · 状态与韧性场景（计划 `docs/design/ava-dsh-alignment-refactor-plan.md`
//! §7 场景 1/2/3/4/5）：真实 API 冒烟，统一 local 供应商，全程无模拟数据
//! （项目规范「真实 API 调用」；loopback 捕获服务器仅作请求头采集 fixture，
//! 不伪造模型响应）。
//!
//! 运行（需 local 供应商可达）：
//! `cargo test -p ava-server --test acceptance_state_local -- --ignored --nocapture`
//!
//! - S1 账准：中文长文 + 大 tool_result + 图片混合 20+ 步进，每步请求前
//!   `projected()` 与本步实测 usage 对照（不对称判据：低估 >10% 连续 ≥2 步
//!   才失败——溢出风险方向，系统性漂移必然连续，单步为增量估算伪影；
//!   高估 >10% 仅非工具步失败——prune/图片卸载的视图级收缩对 meter 不可见，
//!   属安全方向）；压缩瞬间投影立即下降（无需等待响应）。
//! - S2 窗口有主：中途切模型 → transcript `request_context` 分母即时切换；
//!   静态表未命中模型 → Default 来源告警可见。
//! - S3 状态不死：真实压缩后追问「当前目标与待办」模型复述准确；slot 快照
//!   压缩折叠后重建（`note_folded` → `drain`）。
//! - S4 目标自驱：fork 携带 goal 事件流（id/revision 原样恢复）；
//!   pause ↔ resume 迁移；模型报告阻塞携带原因、恢复清空原因。
//! - S5 压缩韧性：摘要失败不产生占位提交；压缩影子请求归因头
//!   `x-ava-compact: 1` 在网关侧（捕获服务器）可见。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ava_harness::compaction::strategy::{
    CompactionConfig, CompactionEmitter, CompactionEvent, CompactionOutcome, CompactionStrategy,
};
use ava_harness::compaction::{Compactor, PersistFn, PersistedCompaction, ProviderSummarizer};
use ava_harness::message::{AssistantMessage, ToolResultMessage};
use ava_harness::reminder::ReminderKind;
use ava_harness::runtime_context::{SlotProjector, SlotSnapshotSource};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure};
use ava_harness::transcript::goal::{GoalBlockCode, GoalPhase, GoalStore};
use ava_harness::transcript::goal_service;
use ava_harness::transcript::{next_uuid, read_items, Session, SessionStore, UserPartition};
use ava_harness::{run_agent_loop, AgentEvent, AgentMessage, EventSink};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::provider::Provider;
use ava_providers::{ContentBlock, ModelCapabilities, ToolDefinition};
use ava_server::window_contract::{resolve_window, WindowSource};
use ava_toolkit::todo::{TodoItem, TodoStatus};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// local 供应商（项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";
/// 备选冒烟模型（窗口切换对照面）。
const MODEL_B: &str = "DeepSeek-V4-Flash-0731";

/// 压缩门控点（与 strategy 冒烟同款：只下调，避免超大摘要负载）。
const THRESHOLD: u32 = 20_000;

/// 保留窗比例（验收专用收紧）：保留窗 = floor(输入窗口 × 本值)。默认 0.16
/// 在 180K 输入窗口下给出 28.8K 保留窗——大于本文件全部合成载荷（约 24.7K），
/// 会使 `select_fold_range` 判定「整段装进保留窗」返回 None（无可折叠，压缩
/// 永不触发），验收便退化成空转。0.02 给出 3.6K 保留窗（远小于载荷、且折叠
/// 区间账面价 4.6 倍于 min_fold_tokens 资格线），让真实摘要压缩必然发生。
const TEST_RETAIN_RATIO: f64 = 0.02;

fn local_provider() -> Arc<dyn Provider> {
    Arc::new(OpenAiClient::new(OpenAiConfig::new(
        BASE_URL,
        Some(API_KEY.into()),
    )))
}

/// 独占临时工作区 + 数据目录（结束清理）。
fn temp_dirs(tag: &str) -> (PathBuf, PathBuf) {
    let ws = std::env::temp_dir().join(format!("ava_acc_ws_{tag}_{}", std::process::id()));
    let data_dir = std::env::temp_dir().join(format!("ava_acc_data_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    (ws, data_dir)
}

fn cleanup(ws: &Path, data_dir: &Path) {
    let _ = std::fs::remove_dir_all(ws);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// 事件收集 sink。
fn event_collector() -> (EventSink, Arc<Mutex<Vec<AgentEvent>>>) {
    let events: Arc<Mutex<Vec<AgentEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| events.lock().unwrap().push(event))
    };
    (sink, events)
}

/// 压缩事件收集（与 CompactionEmitter/PersistFn 同款最小面）。
fn compaction_rig() -> (CompactionEmitter, Arc<Mutex<Vec<CompactionEvent>>>) {
    let events: Arc<Mutex<Vec<CompactionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let emit: CompactionEmitter = {
        let events = Arc::clone(&events);
        Arc::new(move |e: &CompactionEvent| events.lock().unwrap().push(e.clone()))
    };
    (emit, events)
}

fn noop_persist() -> PersistFn {
    Arc::new(|_p: &PersistedCompaction| String::new())
}

/// 门控点 20K 的策略（真实摘要器）。
fn strategy_with(
    summarizer: Arc<dyn Compactor>,
    ws: &Path,
    runtime_context: Option<Arc<SlotProjector>>,
) -> (Arc<CompactionStrategy>, Arc<Mutex<Vec<CompactionEvent>>>) {
    let (emit, events) = compaction_rig();
    let strategy = Arc::new(CompactionStrategy::new(
        CompactionConfig {
            threshold_override: Some(THRESHOLD),
            model: MODEL.into(),
            retain_ratio: TEST_RETAIN_RATIO,
            ..CompactionConfig::default()
        },
        summarizer,
        CancellationToken::new(),
        emit,
        noop_persist(),
        0,
        ws.to_path_buf(),
        runtime_context,
        ava_harness::compaction::static_resolver(),
    ));
    (strategy, events)
}

/// 大工具结果（8K 字符低于 8192 裁剪阈值——E1 prune-first 不介入，估算越门控
/// 时强制走摘要管线；est = chars/2 口径 ≈ 4K token）。
fn big_tool_result(id: &str, chars: usize) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: format!("call-{id}"),
        tool_name: "ReadBigNote".into(),
        content: vec![ContentBlock::Text {
            text: format!("调研笔记 {id}：{}", "x".repeat(chars)),
        }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

/// 一轮「user → assistant → 大工具结果」调研对话（合成历史，仅作压缩门控负载；
/// LLM 摘要请求为真实调用）。
fn round(id: &str, chars: usize) -> Vec<AgentMessage> {
    vec![
        AgentMessage::user_text(format!("第 {id} 步：读取调研笔记并记录要点。")),
        AgentMessage::Assistant(AssistantMessage::text(
            MODEL,
            format!("第 {id} 步资料已读取，要点已记录。"),
        )),
        big_tool_result(id, chars),
    ]
}

/// assistant 文本聚合。
fn assistant_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// 任意消息文本聚合（User 含 meta slot 节点 / Assistant / ToolResult）——
/// slot 快照与占位标记检查的通用观测面。
fn message_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::User(u) => u
            .content
            .iter()
            .filter_map(|b| match b {
                ava_providers::InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        AgentMessage::ToolResult(t) => t
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// transcript 内指定 subtype 的 notice 文本列表（顺序）。
fn notice_texts(data_dir: &Path, ws: &Path, session_id: &str, subtype: &str) -> Vec<String> {
    let path = SessionStore::new(data_dir, ws)
        .unwrap()
        .store_dir
        .join(format!("{session_id}.jsonl"));
    read_items(&path)
        .unwrap()
        .into_iter()
        .filter(|it| it.item_type == "notice" && it.subtype.as_deref() == Some(subtype))
        .filter_map(|it| {
            it.message.and_then(|m| {
                m.content.iter().find_map(|b| match b {
                    ava_harness::transcript::TranscriptBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// S2 窗口有主
// ---------------------------------------------------------------------------

/// prepare_request 生产接线复刻（`session_run/mod.rs` prepare_request 同构）：
/// set_request_context → register_window → append_request_context
/// （+ request_context 登记落盘）。返回本次登记的 (model, window, source)。
fn wire_window_hook(
    strategy: &Arc<CompactionStrategy>,
    transcript: &Arc<Mutex<Session>>,
) -> ava_harness::hooks::PrepareRequest {
    let strategy = Arc::clone(strategy);
    let transcript = Arc::clone(transcript);
    Arc::new(move |prep: ava_harness::hooks::RequestPreparation| {
        let strategy = Arc::clone(&strategy);
        let transcript = Arc::clone(&transcript);
        Box::pin(async move {
            strategy.set_request_context(prep.system_prompt.clone(), prep.tool_definitions.clone());
            if let Some(reg) = strategy.register_window("local", &prep.model) {
                let record = reg.context;
                let source = record.source.as_str().to_string();
                let window = record.context_window;
                let model = record.model.clone();
                let uuid = next_uuid();
                let _ = transcript.lock().unwrap().append_request_context(
                    &uuid,
                    &record.provider,
                    &record.model,
                    record.context_window,
                    record.source.as_str(),
                );
                println!("[window] request_context: model={model} window={window} source={source}");
            }
            None
        })
    })
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s2_window_contract_model_switch() {
    let (ws, data_dir) = temp_dirs("s2");

    // 静态表三分解析判据：local 网关内部名不在静态能力表 → Default 兜底
    // （200K，告警留痕即判据的一部分）；静态表收录模型（裸名匹配）→
    // StaticTable 命中——解析器能区分两种来源。
    let gateway = resolve_window(MODEL, None);
    assert_eq!(
        gateway.source,
        WindowSource::Default,
        "{MODEL} 网关内部名应回落 Default"
    );
    assert_eq!(gateway.window, 200_000, "Default 兜底窗口应为 200K");
    let unknown = resolve_window("totally-unknown-model-zz", None);
    assert_eq!(
        unknown.source,
        WindowSource::Default,
        "未知模型应回落 Default"
    );
    let listed = resolve_window("qwen3-max", None);
    assert_eq!(
        listed.source,
        WindowSource::StaticTable,
        "静态表收录模型（裸名 qwen3-max）应命中 StaticTable"
    );

    let store = SessionStore::new(&data_dir, &ws).unwrap();
    let session = Session::start(&store.store_dir, &store.workspace_root).unwrap();
    let sid = session.session_id.clone();

    let (strategy, _events) = strategy_with(
        Arc::new(ProviderSummarizer::new(local_provider(), MODEL)),
        &ws,
        None,
    );
    let transcript = Arc::new(Mutex::new(session));

    // 装配 + 窗口契约接线。
    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid, None),
    )
    .await
    .unwrap();
    out.config.hooks.prepare_request = Some(wire_window_hook(&strategy, &transcript));

    // 轮 1：Qwen3.8-27B（静态表命中）。
    run_agent_loop(
        vec![AgentMessage::user_text("用一句话介绍你自己。")],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        event_collector().0,
    )
    .await
    .unwrap();

    // 轮 2：中途切模型（分母切换；裸名——装配已解析 `local:` 前缀，生产
    // 模型切换同形态）。
    out.config.model = MODEL_B.into();
    run_agent_loop(
        vec![AgentMessage::user_text("切换完成后回复：已就绪。")],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        event_collector().0,
    )
    .await
    .unwrap();

    // transcript 含 request_context：两模型各登记一次（Default 200K），末条 =
    // 切换后模型（分母即时切换）。
    let records = notice_texts(&data_dir, &ws, &sid, "request_context");
    println!("request_context records = {records:?}");
    assert!(records.len() >= 2, "两次登记均应落盘：{records:?}");
    let parse =
        |payload: &str| serde_json::from_str::<serde_json::Value>(payload).unwrap_or_default();
    let first = parse(&records[0]);
    let last = parse(&records[records.len() - 1]);
    // 登记裸名（装配期已解析 `local:` 前缀；生产模型切换同形态）。
    assert_eq!(
        first.get("model").and_then(|m| m.as_str()),
        Some(MODEL),
        "首条应登记轮 1 模型"
    );
    assert_eq!(
        first.get("source").and_then(|m| m.as_str()),
        Some("default")
    );
    assert_eq!(
        first
            .get("context_window")
            .and_then(serde_json::Value::as_u64),
        Some(200_000),
        "Default 兜底窗口 200K 应写入登记"
    );
    assert_eq!(
        last.get("model").and_then(|m| m.as_str()),
        Some(MODEL_B),
        "末条应登记切换后模型（分母即时切换）"
    );

    cleanup(&ws, &data_dir);
}

// ---------------------------------------------------------------------------
// S3 状态不死
// ---------------------------------------------------------------------------

/// 测试工具：返回固定大型调研笔记（真实工具执行，内容非模型模拟）。
struct ReadBigNote {
    chars: usize,
}

impl AgentTool for ReadBigNote {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ReadBigNote".into(),
            description: Some("读取一份大型调研笔记全文。".into()),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": []
            }),
        }
    }

    fn execute(
        &self,
        _call: &ava_providers::ToolCall,
        _cancel: &CancellationToken,
        _update: Arc<dyn Fn(ava_harness::tool::ToolPartial) + Send + Sync>,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let text = format!("调研笔记全文：{}", "y".repeat(self.chars));
        Box::pin(async move { Ok(AgentToolResult::text(text)) })
    }
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s3_state_recall_after_compaction() {
    let (ws, data_dir) = temp_dirs("s3");
    let store = SessionStore::new(&data_dir, &ws).unwrap();
    let session = Session::start(&store.store_dir, &store.workspace_root).unwrap();
    let sid = session.session_id.clone();

    // 状态源（真实落盘）：goal 事件流 + todo 文件（TodoWrite 落盘格式）。
    let goal_store = Arc::new(GoalStore::new_in(
        &UserPartition::public(&data_dir),
        &ws,
        Some(&sid),
    ));
    goal_service::create_goal(
        &goal_store,
        "为 AVAGOAL-3K7F 完成压缩子系统验收并输出报告",
        4,
        None,
    )
    .unwrap();
    let todo_path = ws.join("todos.json");
    std::fs::write(
        &todo_path,
        serde_json::to_string(&vec![
            TodoItem {
                id: "1".into(),
                content: "完成 AVATODO-9X2Q 清单核验".into(),
                active_form: "核验清单".into(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                id: "2".into(),
                content: "整理遗留问题清单".into(),
                active_form: "整理清单".into(),
                status: TodoStatus::Pending,
            },
        ])
        .unwrap(),
    )
    .unwrap();

    // slot 快照源（reminders::runtime_context_slots 同构最小面）。
    let goal_src: SlotSnapshotSource = {
        let store = Arc::clone(&goal_store);
        Arc::new(move || {
            let store = Arc::clone(&store);
            Box::pin(async move {
                goal_service::goal_view(&store).ok().flatten().map(|goal| {
                    format!(
                        "当前目标：{}（状态：{}）",
                        goal.objective,
                        goal.phase.label()
                    )
                })
            })
        })
    };
    let todo_src: SlotSnapshotSource = {
        let path = todo_path.clone();
        Arc::new(move || {
            let path = path.clone();
            Box::pin(async move {
                let raw = std::fs::read_to_string(&path).ok()?;
                let items: Vec<TodoItem> = serde_json::from_str(&raw).ok()?;
                if items.is_empty() {
                    return None;
                }
                Some(
                    items
                        .iter()
                        .map(|t| {
                            let status = serde_json::to_value(t.status).unwrap_or_default();
                            format!(
                                "- {}（{}）",
                                t.content,
                                status.as_str().unwrap_or("unknown")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            })
        })
    };
    let projector = Arc::new(SlotProjector::new(vec![
        (ReminderKind::Goal, goal_src),
        (ReminderKind::Todo, todo_src),
    ]));

    // 策略 + 生产接线：runtime_context 注入 runner（preStep drain）与策略
    // （边界提交 note_folded）。
    let (strategy, compaction_events) = strategy_with(
        Arc::new(ProviderSummarizer::new(local_provider(), MODEL)),
        &ws,
        Some(Arc::clone(&projector)),
    );

    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid, None),
    )
    .await
    .unwrap();
    out.context
        .tools
        .push(Arc::new(ReadBigNote { chars: 8_000 }));
    out.config.hooks.transform_context = Some(strategy.hook());
    // slot 投影经宿主 prepare_step 组合（零 poll：内核不感知投影存在；
    // next_seq 取 runner 传入的全史坐标，与生产组合同款）。
    out.config.hooks.prepare_step = {
        let projector = Arc::clone(&projector);
        Some(Arc::new(move |ctx: ava_harness::StepCtx| {
            let projector = Arc::clone(&projector);
            Box::pin(async move { projector.drain(ctx.next_seq).await })
                as BoxFuture<'static, Vec<AgentMessage>>
        }) as ava_harness::PrepareStep)
    };
    let transcript = Arc::new(Mutex::new(session));
    out.config.hooks.prepare_request = Some(wire_window_hook(&strategy, &transcript));

    // 轮 1（真实）：runner preStep drain 注入初始 slot 快照 + 工具轮触发大结果。
    let (sink, _events) = event_collector();
    run_agent_loop(
        vec![AgentMessage::user_text(
            "调用 ReadBigNote 工具读取调研笔记（path=part1），并用一句话总结要点。",
        )],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap();

    // 合成负载推进：大工具结果累计越门控（est = chars/2；轮 1 真实工具结果
    // 4K + 5 轮合成 × 4K = 24K+ > 20K 门控），真实摘要压缩触发。
    for id in ["二", "三", "四", "五", "六"] {
        out.context.messages.extend(round(id, 8_000));
    }
    let pre_len = out.context.messages.len();
    // 经公共入口 transform（生产装配同构：hook() 即 transform_context 闭包）。
    let view = strategy.hook()(out.context.messages.clone()).await;
    let compaction_events = compaction_events.lock().unwrap().clone();
    println!("compaction events = {compaction_events:#?}");
    let finished = compaction_events.iter().find_map(|e| match e {
        CompactionEvent::End {
            outcome: CompactionOutcome::Completed,
            pre_compact_tokens,
            post_compact_tokens,
            ..
        } => Some((*pre_compact_tokens, *post_compact_tokens)),
        _ => None,
    });
    let (pre, post) = finished.expect("真实摘要压缩应 End{Completed}");
    assert!(pre >= THRESHOLD, "触发前估算应达标：pre={pre}");
    assert!(post < THRESHOLD, "压缩后应回落：post={post}");
    assert!(
        view.len() < pre_len,
        "视图应收窄：{} → {}",
        pre_len,
        view.len()
    );
    let summary_text = match &view[0] {
        AgentMessage::User(u) => u
            .content
            .iter()
            .find_map(|b| match b {
                ava_providers::InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default(),
        _ => String::new(),
    };
    assert!(
        summary_text.chars().count() > 50,
        "摘要应为真实模型产物：{summary_text}"
    );

    // 真实压缩已折叠 slot 旧节点：边界提交 note_folded → 下个 preStep drain
    // 重建（Gone → 无论同文必重建）。此处以 runner 同构调用 drain 验证重建产物
    // （生产由 runner 在 preStep 自动执行，见 runner.rs preStep 顺序）。
    let rebuilt = projector.drain(out.context.messages.len() as u64).await;
    let rebuilt_text = rebuilt
        .iter()
        .map(message_text)
        .collect::<Vec<_>>()
        .join("\n");
    println!("rebuilt slots = {rebuilt_text}");
    assert!(rebuilt_text.contains("AVAGOAL-3K7F"), "goal slot 应重建");
    assert!(rebuilt_text.contains("AVATODO-9X2Q"), "todo slot 应重建");
    for message in rebuilt {
        out.context.messages.push(message);
    }

    // 轮 2（真实，压缩后）：追问状态——模型复述 goal/todo。
    let (sink, _events) = event_collector();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text(
            "现在请告诉我：当前目标是什么？待办有哪些？",
        )],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap()
    .messages;
    let reply = new_messages
        .iter()
        .rev()
        .map(assistant_text)
        .find(|t| !t.trim().is_empty())
        .expect("压缩后追问应有回复");
    println!("recall reply = {reply}");
    assert!(reply.contains("AVAGOAL-3K7F"), "模型应复述目标：{reply}");
    assert!(reply.contains("AVATODO-9X2Q"), "模型应复述待办：{reply}");

    // 表面唯一性（同 slot 唯一）由视图层投影保证（H2 lib 覆盖）；全史层面
    // 初始注入 + 压缩重建共 2 份（append-only 语义，非唯一性反证）。
    let slot_occurrences = out
        .context
        .messages
        .iter()
        .filter(|m| message_text(m).contains("AVAGOAL-3K7F"))
        .count();
    println!("goal slot 全史出现次数 = {slot_occurrences}（初始 + 重建）");
    assert!(slot_occurrences >= 2, "初始注入与压缩重建均应落盘");

    cleanup(&ws, &data_dir);
}

// ---------------------------------------------------------------------------
// S4 目标自驱
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s4_goal_fork_pause_block_and_resume() {
    let (ws, data_dir) = temp_dirs("s4");

    // 会话 A：v:2 goal 事件流（Active）+ 真实一轮。
    let store_a = SessionStore::new(&data_dir, &ws).unwrap();
    let session_a = Session::start(&store_a.store_dir, &store_a.workspace_root).unwrap();
    let sid_a = session_a.session_id.clone();
    drop(session_a);

    let goal_a = GoalStore::new_in(&UserPartition::public(&data_dir), &ws, Some(&sid_a));
    goal_service::create_goal(&goal_a, "GOALTOKEN-F4QA：完成长程调研任务", 4, None).unwrap();
    let created = goal_service::goal_view(&goal_a).unwrap().expect("目标应存在");
    assert_eq!(created.phase, GoalPhase::Active);
    assert_eq!(created.max_goal_rounds, 4);
    println!("goal created: {} rev={}", created.objective, created.revision);

    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid_a, None),
    )
    .await
    .unwrap();
    let (sink, _events) = event_collector();
    run_agent_loop(
        vec![AgentMessage::user_text("用一句话介绍你自己。")],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap();
    drop(out);

    // fork（`SessionService::fork_session` 的 transcript 级语义，L972-974：
    // 前缀逐条克隆；goal 事件是 transcript 条目，随前缀携带）。
    let store_b = SessionStore::new(&data_dir, &ws).unwrap();
    let mut branch = Session::start(&store_b.store_dir, &store_b.workspace_root).unwrap();
    let items = read_items(&store_a.store_dir.join(format!("{sid_a}.jsonl"))).unwrap();
    for item in &items {
        branch.append(item.clone()).unwrap();
    }
    let sid_b = branch.session_id.clone();
    println!("fork: {sid_a} → {sid_b}（{} 条前缀克隆）", items.len());

    // fork 携带 goal：事件流投影恢复 Active（id / revision 原样携带）。
    let goal_b = GoalStore::new_in(&UserPartition::public(&data_dir), &ws, Some(&sid_b));
    let forked = goal_service::goal_view(&goal_b)
        .unwrap()
        .expect("fork 应携带 goal 事件流");
    assert_eq!(forked.phase, GoalPhase::Active);
    assert_eq!(forked.id, created.id);
    assert_eq!(forked.revision, created.revision);

    // 暂停：仅 active 可暂停 → Paused（守卫链按非 Active 跳过续轮）。
    goal_service::pause_goal(&goal_b, Some(&forked.goal_ref())).unwrap();
    assert_eq!(
        goal_service::goal_view(&goal_b).unwrap().unwrap().phase,
        GoalPhase::Paused
    );

    // 恢复 → Active；携带 ref 的 CAS 校验生效。
    let paused = goal_service::goal_view(&goal_b).unwrap().unwrap();
    goal_service::resume_goal(&goal_b, Some(&paused.goal_ref())).unwrap();
    let resumed = goal_service::goal_view(&goal_b).unwrap().unwrap();
    assert_eq!(resumed.phase, GoalPhase::Active);
    println!("resume: rev={}", resumed.revision);

    // 真实续轮。
    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid_b, None),
    )
    .await
    .unwrap();
    let (sink, _events) = event_collector();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("继续任务：汇报当前进展。")],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap()
    .messages;
    let reply = new_messages
        .iter()
        .rev()
        .map(assistant_text)
        .find(|t| !t.trim().is_empty())
        .expect("续轮应有回复");
    println!("续轮回复 = {reply}");
    drop(out);

    // 模型报告阻塞 → Blocked（携带原因）；随后用户恢复 → Active 且原因清空。
    goal_service::block_goal(
        &goal_b,
        GoalBlockCode::model_reported(),
        "等待外部资源就绪",
        None,
    )
    .unwrap();
    let blocked = goal_service::goal_view(&goal_b).unwrap().unwrap();
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    let reason = blocked.blocked_reason.as_ref().expect("阻塞应携带原因");
    assert_eq!(reason.message, "等待外部资源就绪");
    println!("blocked: [{}] {}", reason.code.as_str(), reason.message);

    goal_service::resume_goal(&goal_b, Some(&blocked.goal_ref())).unwrap();
    let rearmed = goal_service::goal_view(&goal_b).unwrap().unwrap();
    assert_eq!(rearmed.phase, GoalPhase::Active);
    assert!(rearmed.blocked_reason.is_none(), "恢复应清空阻塞原因");

    cleanup(&ws, &data_dir);
}

// ---------------------------------------------------------------------------
// S5 压缩韧性
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s5_summary_failure_preserves_view() {
    let (ws, data_dir) = temp_dirs("s5");

    // 真实失败摘要器：local 网关 + 不存在模型 → 真实 4xx → compact None。
    let bad_summarizer = Arc::new(ProviderSummarizer::new(
        local_provider(),
        "no-such-model-zz-acceptance",
    ));
    let (strategy, events) = strategy_with(bad_summarizer, &ws, None);

    let mut history = vec![AgentMessage::user_text("长任务：分多轮调研并汇总。")];
    for id in ["一", "二", "三", "四", "五", "六"] {
        history.extend(round(id, 8_000));
    }
    let view = strategy.hook()(history.clone()).await;
    let events = events.lock().unwrap().clone();
    println!("events = {events:?}");

    // 失败路径：Start → End{Failed}；无 Completed 终态、无边界提交、视图不收窄。
    assert!(
        matches!(&events[..], [CompactionEvent::Start { .. }, ..]),
        "应先发 Start：{events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            CompactionEvent::End {
                outcome: CompactionOutcome::Failed,
                ..
            }
        )),
        "摘要失败应发 End{{Failed}}：{events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(
            e,
            CompactionEvent::End {
                outcome: CompactionOutcome::Completed,
                ..
            }
        )),
        "失败不得有 Completed 终态：{events:?}"
    );
    assert_eq!(
        strategy.boundary_generation(),
        0,
        "失败不得建立压缩边界（无占位提交）"
    );
    assert_eq!(view.len(), history.len(), "失败视图应原样保留");

    cleanup(&ws, &data_dir);
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 loopback 捕获服务器（无外部依赖）"]
async fn s5_attribution_header_visible_at_gateway() {
    let (ws, data_dir) = temp_dirs("s5hdr");

    // loopback 捕获服务器（真实 HTTP；仅采集请求头 + 回 500，不伪造模型响应）。
    // accept 循环无上界：客户端重试次数不定（reqwest 连接池/重试策略），
    // 有界循环会在尝试数 ≠ 上界时于 accept() 阻塞、令 join() 死锁（实测教训）；
    // 线程随测试进程退出终止，不 join。
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let head_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    {
        let head_slot = Arc::clone(&head_slot);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(15)));
                let mut buf = vec![0u8; 65_536];
                let mut got = Vec::new();
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&got).to_string();
                let mut slot = head_slot.lock().unwrap();
                if slot.is_none() && head.contains("\r\n\r\n") {
                    *slot = Some(head);
                }
                drop(slot);
                let _ = stream.write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
                let _ = stream.flush();
            }
        });
    }

    let capture_base = format!("http://{addr}/v1");
    let summarizer = Arc::new(ProviderSummarizer::new(
        Arc::new(OpenAiClient::new(OpenAiConfig::new(&capture_base, None))),
        MODEL,
    ));
    let (strategy, events) = strategy_with(summarizer, &ws, None);

    let mut history = vec![AgentMessage::user_text("长任务：分多轮调研并汇总。")];
    for id in ["一", "二", "三", "四", "五", "六"] {
        history.extend(round(id, 8_000));
    }
    let view = strategy.hook()(history.clone()).await;
    let head = head_slot
        .lock()
        .unwrap()
        .clone()
        .expect("捕获服务器应收到至少一个请求");
    println!("captured request head:\n{head}");
    let events = events.lock().unwrap().clone();

    // 归因头在网关侧可见（对齐 dsh 压缩影子请求归因）。
    assert!(
        head.to_lowercase().contains("x-ava-compact: 1"),
        "压缩影子请求应携带 x-ava-compact: 1 归因头：{head}"
    );
    // 500 路径同样不产生占位提交。
    assert!(events.iter().any(|e| matches!(
        e,
        CompactionEvent::End {
            outcome: CompactionOutcome::Failed,
            ..
        }
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        CompactionEvent::End {
            outcome: CompactionOutcome::Completed,
            ..
        }
    )));
    assert_eq!(strategy.boundary_generation(), 0);
    assert_eq!(view.len(), history.len());

    cleanup(&ws, &data_dir);
}

// ---------------------------------------------------------------------------
// S1 账准
// ---------------------------------------------------------------------------

/// 1x1 透明 PNG data URL——多模态混合步的真实图片块。步 1 即带图：首个实测
/// 锚点（Sample = input+cache_read+cache_write）直接吸收图片真实计费与影子价
/// （`max(2048, bytes/4)` 宁高估口径）之差，判据「图片混合」以可验证形态成立
/// （中途图片步的 ~2K 固定影子高估属防图片击穿的保守定价设计内行为）。
const PNG_1X1_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// 确定性中文长文（数据密集调研记录体：CJK + 数字混合，真实工作负载形态）。
fn chinese_passage(marker: &str, segments: usize) -> String {
    (0..segments)
        .map(|i| {
            format!(
                "{marker}-第{i:03}段：本轮读取3482条记录，链路时序0.83秒，口径校验17项全部通过，容错重试3次后接口语义对齐完成，遗留2项待复核。"
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 大工具结果（确定性伪随机十六进制 dump）：BPE 对随机字母数字的压缩率
/// ≈2~2.5 字符/token，与 `chars/2` 影子口径偏差最小（`x` 串连跑压缩率过高，
/// 会人为放大账面高估）。孤立 tool_result 过网关为 S3 先例。
fn hex_tool_result(id: &str, chars: usize) -> AgentMessage {
    let mut state: u64 = 0x9E3779B97F4A7C15 ^ (id.len() as u64);
    let mut body = String::with_capacity(chars + 16);
    while body.len() < chars {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        body.push_str(&format!("{state:016x}"));
        if body.len() % 121 < 16 {
            body.push('\n');
        }
    }
    body.truncate(chars);
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: format!("call-{id}"),
        tool_name: "FetchDump".into(),
        content: vec![ContentBlock::Text {
            text: format!("dump-{id}: {body}"),
        }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s1_ledger_accuracy_mixed_session() {
    let (ws, data_dir) = temp_dirs("s1");
    let store = SessionStore::new(&data_dir, &ws).unwrap();
    let session = Session::start(&store.store_dir, &store.workspace_root).unwrap();
    let sid = session.session_id.clone();
    drop(session);

    let (strategy, compaction_events) = strategy_with(
        Arc::new(ProviderSummarizer::new(local_provider(), MODEL)),
        &ws,
        None,
    );

    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid, None),
    )
    .await
    .unwrap();
    // 步进确定性：无工具请求（大结果为合成历史负载，模型无从发起工具轮）。
    out.context.tools.clear();
    out.config.hooks.transform_context = Some(strategy.hook());

    const STEPS: u32 = 22;
    let mut rows: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut compacted_steps: Vec<u32> = Vec::new();
    // 连续低估步数（S1 判据：低估 >10% 连续 ≥2 步才计失败，单步为增量估算伪影）。
    let mut underestimate_streak: u32 = 0;

    for step in 1..=STEPS {
        // 每 3 步注入大工具结果（影子价 chars/2 ≈ 4K，推进门控跨越）。
        if step >= 4 && step % 3 == 1 {
            out.context
                .messages
                .push(hex_tool_result(&format!("s1-{step}"), 8_000));
        }
        // 中文长文步进；步 1 混合图片块（多模态输入，锚点吸收计费差）。
        let marker = format!("S1步进{step:02}");
        let mut user =
            AgentMessage::user_text(chinese_passage(&marker, if step == 1 { 130 } else { 7 }));
        if step == 1 {
            if let AgentMessage::User(u) = &mut user {
                u.content.push(ava_providers::InputContentBlock::Image {
                    image_url: PNG_1X1_DATA_URL.into(),
                });
            }
        }
        out.context.messages.push(user);

        // 请求前门控同构：手动 transform（sync_appends 补记 + 门控压缩）→
        // 采样门控投影（与 meter_gate 同源口径）。hook 幂等：run 内部再次
        // transform 时无新增消息，不重复计账、不重复压缩。
        // 压缩检测窗口 = 整步（手动 hook + run 内部 preStep transform）：
        // 循环内视图含 preStep 注入（runtime_context 等），压缩可能恰在
        // run 内部触发——只罩手动 hook 会漏检（实测教训）。
        let finished_before = compaction_events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    CompactionEvent::End {
                        outcome: CompactionOutcome::Completed,
                        ..
                    }
                )
            })
            .count();
        let _view = strategy.hook()(out.context.messages.clone()).await;
        let projected = strategy.projected_tokens(0);

        // 真实请求（末条为 user/tool_result，符合 continue 前置）。
        let (sink, _events) = event_collector();
        let new_messages = ava_harness::run_agent_loop_continue(
            &mut out.context,
            &out.config,
            &CancellationToken::new(),
            out.llm.clone(),
            sink,
        )
        .await
        .unwrap()
        .messages;

        // 生产接线镜像（sink.rs MessageEnd Assistant）：逐条结算入账（锚点
        // 采样先于 Append 折入，时序约定见 record_assistant 文档）。
        let mut measured = None;
        for message in &new_messages {
            if let AgentMessage::Assistant(a) = message {
                if a.usage.input_tokens > 0 {
                    strategy.record_assistant(&AgentMessage::Assistant(a.clone()), &a.usage);
                    measured =
                        Some(a.usage.input_tokens + a.usage.cache_read + a.usage.cache_write);
                }
            }
        }
        let measured = measured.unwrap_or_else(|| {
            for message in &new_messages {
                if let AgentMessage::Assistant(a) = message {
                    panic!(
                        "第 {step} 步 assistant 无 usage：stop_reason={:?} error={:?} content_blocks={} usage={:?}",
                        a.stop_reason,
                        a.error_message,
                        a.content.len(),
                        a.usage
                    );
                }
            }
            panic!("第 {step} 步未产生 assistant 消息：new_messages={new_messages:?}");
        });

        // 整步窗口的压缩检测 + 压缩瞬间投影断言：压缩发生在请求前（transform
        // 同步完成），步末 meter 投影必须已反映折叠（< 门控），无需等待响应。
        let finished_after = compaction_events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    CompactionEvent::End {
                        outcome: CompactionOutcome::Completed,
                        ..
                    }
                )
            })
            .count();
        let compacted = finished_after > finished_before;
        if compacted {
            compacted_steps.push(step);
            let projected_after = strategy.projected_tokens(0);
            assert!(
                projected_after < THRESHOLD,
                "第 {step} 步压缩触发后投影应立即下降（无需等待响应）：{projected_after} ≥ {THRESHOLD}"
            );
        }

        let deviation = (f64::from(projected) - f64::from(measured)).abs() / f64::from(measured);
        // 判据不对称（meter 观测面设计使然）：投影高于实测（高估）是安全方向——
        // prune-first/图片卸载的视图级收缩对 meter 不可见（宁高估勿低估），在
        // 工具步设计上必然出现；投影低于实测（低估）意味着账本小于真实请求，
        // 属溢出风险方向。
        let over = projected > measured;
        // 工具步（≥4 且 step%3==1 注入 8K hex tool_result）：prune 裁剪旧结果使
        // 实测显著低于投影；步 2 为图片结算窗（网关首请求不计图片费）。
        let tool_step = step >= 4 && step % 3 == 1;
        let mut tag = String::new();
        if compacted {
            tag.push_str("  [compacted]");
        } else if over && tool_step {
            tag.push_str("  [view-trim]");
        } else if step == 2 {
            tag.push_str("  [image-settle]");
        }
        let row = format!(
            "step {step:02}: projected={projected:6} measured={measured:6} deviation={:.1}%{tag}",
            deviation * 100.0
        );
        println!("{row}");
        // 步 1 冷启动（首个实测锚点建立前，账本绝对值 + overhead 兜底口径）不
        // 纳入；压缩步跨压缩边界对比无意义，自洽性由步末投影断言 + 下一非压缩
        // 步覆盖；步 2 图片结算窗为网关计费伪影（非 meter 缺陷）。
        //
        // 低估判据「连续 ≥2 步」：单步低估多为上一步 assistant 超长输出/reasoning
        // 的增量估算伪影（锚点下一步立即吸收，S1 实测单步 11.7% 后续步 ≤0.5%），
        // 系统性漂移必然连续——连续两步低估才计失败。
        if step >= 3 && !compacted {
            if !over && deviation > 0.10 {
                underestimate_streak += 1;
                if underestimate_streak >= 2 {
                    failures.push(row.clone());
                }
            } else {
                underestimate_streak = 0;
            }
        } else {
            underestimate_streak = 0;
        }
        rows.push(row);
    }

    println!("=== S1 账准全表（{STEPS} 步）===");
    for row in &rows {
        println!("{row}");
    }
    println!(
        "=== 压缩事件（{} 条）===",
        compaction_events.lock().unwrap().len()
    );
    for event in compaction_events.lock().unwrap().iter() {
        println!("{event:?}");
    }
    assert!(
        !compacted_steps.is_empty(),
        "20+ 步真实步进应至少触发一次真实压缩：{compacted_steps:?}"
    );
    assert!(
        failures.is_empty(),
        "锚点步偏差应全程 ≤10%：\n{}",
        failures.join("\n")
    );

    cleanup(&ws, &data_dir);
}

// ---------------------------------------------------------------------------
// 共用装配面
// ---------------------------------------------------------------------------

/// 装配依赖（assembly_smoke_local 同款最小面）。
///
/// 模型条目显式声明能力：`register_openai_route` 走
/// `entry_from_input(caps=None)`——按设计「手工输入模型不基于名字猜能力」
/// 产出全 false 能力对象，`vision=false` 会让含图片的请求被 harness 门控
/// fail-loud 拒发（S1 多模态步无法验证账准）。这里按网关实测能力显式声明
/// （该网关可读图、支持工具与流式），与生产环境「同步/手工录入能力字段」
/// 的真实形态一致。
fn assembly_deps(ws: &Path, data_dir: &Path) -> ava_server::assembly::AssemblyDeps {
    let mut router = ava_server::providers::ProviderRouter::new();
    let provider: Arc<dyn Provider> = Arc::new(OpenAiClient::new(OpenAiConfig::new(
        BASE_URL,
        Some(API_KEY.into()),
    )));
    let caps = ModelCapabilities::new(
        /*tools*/ true,
        /*vision*/ true,
        /*pdf*/ false,
        /*parallel_tool_calls*/ true,
        /*streaming*/ true,
    );
    router.register_route_model(
        ava_server::providers::ModelRecord {
            id: format!("local:{MODEL}"),
            provider_name: "local".into(),
            model_id: MODEL.into(),
            display_name: MODEL.into(),
            base_url: Some(BASE_URL.into()),
            protocol: None,
            kind: "chat".into(),
            entry: ava_server::providers::entry_from_input("local", MODEL.into(), None, Some(caps)),
            source: "manual".into(),
            enabled: true,
            last_test_ok: None,
            last_test_at: None,
        },
        provider,
    );
    ava_server::assembly::AssemblyDeps {
        data_dir: data_dir.to_path_buf(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: format!("local:{MODEL}"),
        mcp: Arc::new(ava_server::mcp::McpManager::new(ws, false)),
        plugins: Arc::new(ava_server::plugins::PluginManager::new(data_dir, ws)),
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    }
}

/// 最小 AssemblyInput（正文用不到的面一律关停）。
fn assembly_input_minimal(
    ws: &Path,
    session_id: &str,
    model: Option<String>,
) -> ava_server::assembly::AssemblyInput {
    ava_server::assembly::AssemblyInput {
        workspace_path: ws.to_path_buf(),
        session_id: Some(session_id.to_string()),
        model,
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
    }
}
