//! P4 冒烟：压缩重构保留窗管线 + local 供应商真实 API（设计
//! `docs/ava-server/design/compaction-retention-window-refactor.md` §5 P4 / §6 冒烟红线）。
//!
//! 单轮长任务复刻 50 步形态：单 user 指令 + Burst 工具桩逐次驱动 50 步工具
//! 往返（每 10 步一条 20K 字符超长结果触发 E1 prune，其余 4K 字符累积触发
//! 折叠）。真实摘要器 ProviderSummarizer 走同一 local 供应商。
//!
//! 验证（§6 冒烟红线 + P3/D6 事件口径）：
//! - post 复位保留窗水位（post < threshold，精确水位打印供报告）；
//! - `messages_summarized > 0`（前端条数回显数据源）；
//! - agent 续跑无失败重试（无 ProviderRetrying / CompactionEvent::End{Failed}）；
//! - Prune 事件生效（count > 0、tokens_saved > 0，前端 tool_pruned 行数据源）。
//!
//! 运行方式（需 local 供应商可达，约 5-15 分钟）：
//! `cargo test -p ava-server --test compaction_smoke_local -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ava_harness::compaction::{
    CompactionConfig, CompactionEmitter, CompactionEvent, CompactionOutcome, CompactionStrategy,
    PersistFn, PersistedCompaction, ProviderSummarizer,
};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::{run_agent_loop, AgentEvent, AgentMessage, EventSink};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

/// 总步数（复刻 dsh 50 步形态）。
const TOTAL_STEPS: u32 = 50;
/// 常规结果字符数（≤ 8192 不触发 prune，累积触发折叠）。
const PLAIN_CHARS: usize = 4_000;
/// 超长结果字符数（> 8192 触发 E1 prune，每 10 步一条）。
const HUGE_CHARS: usize = 20_000;
/// 压缩阈值 / 窗口（retain = floor(60K × 0.16) = 9.6K）。
const THRESHOLD: u32 = 20_000;
const WINDOW: u32 = 60_000;

/// Burst 工具桩：内建计数器驱动确定性 50 步形态。
///
/// 第 i 次调用返回带序号的大结果 + 「继续调用」尾提示（落在于 1K 字符内，
/// 超长结果被 prune 后仍保留尾段指令）；每 10 步返回超长结果（prune 触发源）；
/// 第 TOTAL_STEPS 次改为收尾指令；其后防跑飞。
struct BurstTool {
    calls: Mutex<Vec<u32>>,
}

impl BurstTool {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }
}

impl AgentTool for BurstTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Burst".into(),
            description: Some("长任务模拟工具：返回带序号的大段结果".into()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let i = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(0);
            calls.len() as u32
        };
        let chars = if i % 10 == 0 { HUGE_CHARS } else { PLAIN_CHARS };
        let text = format!(
            "Burst #{i}/{TOTAL_STEPS} result\n{}\nBurst #{i} done. {}",
            "x".repeat(chars),
            if i < TOTAL_STEPS {
                format!(
                    "请继续调用 Burst 工具（第 {} 次），不要总结、不要停止。",
                    i + 1
                )
            } else {
                format!("全部 {TOTAL_STEPS} 次调用已完成。请向用户总结本次任务（报告总调用次数），之后不要再调用 Burst。")
            }
        );
        Box::pin(async move {
            Ok(AgentToolResult {
                content: vec![ContentBlock::Text { text }],
                details: serde_json::Value::Null,
                terminate: false,
                added_tool_names: Vec::new(),
            })
        })
    }
}

/// 事件收集 sink（同步闭包，直接入 Mutex Vec）。
fn event_collector() -> (EventSink, Arc<Mutex<Vec<AgentEvent>>>) {
    let events: Arc<Mutex<Vec<AgentEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| events.lock().unwrap().push(event))
    };
    (sink, events)
}

/// 独占临时工作区 + 数据目录（结束清理）。
fn temp_dirs(tag: &str) -> (PathBuf, PathBuf) {
    let ws = std::env::temp_dir().join(format!("ava_comp_smoke_ws_{tag}_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_comp_smoke_data_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    (ws, data_dir)
}

/// assistant 文本聚合（各 Text 块拼接）。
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

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达，耗时约 5-15 分钟"]
async fn compaction_retention_window_single_turn_long_task() {
    let (ws, data_dir) = temp_dirs("p4");
    let provider: Arc<dyn ava_providers::Provider> = Arc::new(OpenAiClient::new(
        OpenAiConfig::new(BASE_URL, Some(API_KEY.into())),
    ));

    let mut router = ava_server::providers::ProviderRouter::new();
    router.register_openai_route("local", MODEL, BASE_URL, Arc::clone(&provider));
    let deps = ava_server::assembly::AssemblyDeps {
        data_dir: data_dir.clone(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(&data_dir)),
        router: Arc::new(Mutex::new(router)),
        default_model: format!("local:{MODEL}"),
        mcp: Arc::new(ava_server::mcp::McpManager::new(&ws, false)),
        plugins: Arc::new(ava_server::plugins::PluginManager::new(&data_dir, &ws)),
        extra_tools: vec![BurstTool::new() as Arc<dyn AgentTool>],
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    };
    let input = ava_server::assembly::AssemblyInput {
        workspace_path: ws.clone(),
        session_id: Some("smoke-compaction-p4".into()),
        model: Some(format!("local:{MODEL}")),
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
    let mut out = ava_server::assembly::assemble(&deps, input).await.unwrap();

    let (emit, compaction_events) = {
        let events: Arc<Mutex<Vec<CompactionEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink: CompactionEmitter = {
            let events = Arc::clone(&events);
            Arc::new(move |e: &CompactionEvent| events.lock().unwrap().push(e.clone()))
        };
        (sink, events)
    };
    let persisted: Arc<Mutex<Vec<PersistedCompaction>>> = Arc::new(Mutex::new(Vec::new()));
    let persist: PersistFn = {
        let persisted = Arc::clone(&persisted);
        Arc::new(move |p: &PersistedCompaction| {
            persisted.lock().unwrap().push(p.clone());
            "test-uuid".to_string()
        })
    };
    let strategy = Arc::new(CompactionStrategy::new(
        CompactionConfig {
            threshold_override: Some(THRESHOLD),
            window_override: Some(WINDOW),
            min_fold_tokens: 2_000,
            model: format!("local:{MODEL}"),
            ..CompactionConfig::default()
        },
        Arc::new(ProviderSummarizer::new(provider, MODEL)),
        CancellationToken::new(),
        emit,
        persist,
        0,
        ws.clone(),
        None,
        ava_harness::compaction::static_resolver(),
    ));
    out.config.hooks.transform_context = Some(strategy.hook());

    let (sink, agent_events) = event_collector();
    let started_at = std::time::Instant::now();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text(format!(
            "请连续调用 Burst 工具完成本任务：每次调用后按结果末尾的提示行动，\
             直到 Burst 宣布全部 {TOTAL_STEPS} 次完成。中途不要总结、不要停止。\
             全部完成后向用户报告总共调用了多少次。"
        ))],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap()
    .messages;
    let elapsed = started_at.elapsed();

    // ── 断言（§6 冒烟红线 + P3/D6 事件口径）────────────────────────────

    // 50 步形态下限：Burst 调用 ≥ 30（模型行为裕度，实际值打印进报告）。
    let burst_calls = out
        .context
        .messages
        .iter()
        .filter(|m| matches!(m, AgentMessage::ToolResult(tr) if tr.tool_name == "Burst"))
        .count();
    assert!(
        burst_calls >= 30,
        "Burst 调用 {burst_calls} 次，低于 50 步形态下限 30"
    );

    // 续跑无失败重试（AgentEvent 流无 ProviderRetrying）。
    let agent_events = agent_events.lock().unwrap();
    assert!(
        !agent_events
            .iter()
            .any(|e| matches!(e, AgentEvent::ProviderRetrying { .. })),
        "出现传输层失败重试"
    );
    drop(agent_events);

    // 压缩事件：Start → End 闭环，无 Failed（「Start 必有终态」红线）。
    let events = compaction_events.lock().unwrap().clone();
    let started_count = events
        .iter()
        .filter(|e| matches!(e, CompactionEvent::Start { .. }))
        .count();
    let finished: Vec<(u32, u32, usize)> = events
        .iter()
        .filter_map(|e| match e {
            CompactionEvent::End {
                outcome: CompactionOutcome::Completed,
                pre_compact_tokens,
                post_compact_tokens,
                messages_summarized,
                ..
            } => Some((
                *pre_compact_tokens,
                *post_compact_tokens,
                *messages_summarized,
            )),
            _ => None,
        })
        .collect();
    assert!(
        !events.iter().any(|e| matches!(
            e,
            CompactionEvent::End {
                outcome: CompactionOutcome::Failed,
                ..
            }
        )),
        "压缩失败终态"
    );
    assert!(started_count >= 1, "压缩未触发");
    assert_eq!(started_count, finished.len(), "Start 与 End 未一一闭环");

    // 每次折叠：pre > post、messages_summarized > 0（前端条数回显数据源）、
    // post 复位保留窗水位（post < threshold）。
    for (pre, post, summarized) in &finished {
        assert!(pre > post, "post 未低于 pre: {pre} → {post}");
        assert!(*summarized > 0, "折叠计数为 0: {pre} → {post}");
        assert!(post < &THRESHOLD, "post 未复位保留窗水位: {post}");
    }

    // Prune 事件（P3/D6）：超长结果每 10 步一条，必然裁中。
    let pruned: Vec<(usize, u32)> = events
        .iter()
        .filter_map(|e| match e {
            CompactionEvent::Prune {
                count,
                tokens_saved,
            } => Some((*count, *tokens_saved)),
            _ => None,
        })
        .collect();
    assert!(!pruned.is_empty(), "无 Prune 事件（超长工具结果未被裁剪）");
    assert!(
        pruned.iter().any(|(count, saved)| *count > 0 && *saved > 0),
        "Prune 事件计数/省额为 0: {pruned:?}"
    );

    // 最终 assistant 总结非空；跑满 50 步时应报告总次数（续跑质量证据）。
    let final_text = new_messages
        .iter()
        .rev()
        .map(assistant_text)
        .find(|t| !t.trim().is_empty())
        .expect("final assistant text");
    assert!(!final_text.trim().is_empty());
    if burst_calls == TOTAL_STEPS as usize {
        assert!(
            final_text.contains("50"),
            "跑满 {burst_calls} 步但总结未报告总次数: {final_text}"
        );
    }

    // ── 报告素材（--nocapture 输出）──────────────────────────────────
    println!("\n===== P4 冒烟数据 =====");
    println!("耗时: {elapsed:.1?}，Burst 调用: {burst_calls} 次");
    let retain = (WINDOW as f64 * 0.16) as u32;
    println!("threshold = {THRESHOLD}，window = {WINDOW}，retain ≈ {retain}");
    println!("--- 折叠事件 ---");
    for (pre, post, summarized) in &finished {
        println!("Finished: pre = {pre} → post = {post} tokens（折叠 {summarized} 条）");
    }
    for (count, saved) in &pruned {
        println!("Pruned: count = {count}，tokens_saved = {saved}");
    }
    println!("--- 落盘 payload ---");
    for p in persisted.lock().unwrap().iter() {
        println!(
            "boundary = {}，source = {}，summarized = {}，pre = {} → post = {}",
            p.boundary, p.source, p.messages_summarized, p.pre_tokens, p.post_tokens
        );
    }
    println!("--- 最终总结 ---\n{final_text}");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
