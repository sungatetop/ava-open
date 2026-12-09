//! `strategy` 真实 API 冒烟测试（`#[ignore]`，默认跳过；经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 验证自动压缩管线对真实 OpenAI 兼容供应商端到端可用（项目规范：真实 API 测试
//! 统一 local 供应商）：门控触发（新公式：标称 − min(输出, 20K) − 13K）→
//! 真实 LLM 摘要 → 边界提交落盘 → 视图收窄且估算回落至阈值以下。
//!
//! 运行：`cargo test -p ava-server --lib smoke -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use crate::message::{AssistantMessage, StopReason, ToolResultMessage};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::provider::Provider;
use ava_providers::types::Usage;
use crate::compaction::ProviderSummarizer;
use std::path::PathBuf;

/// local 供应商（项目冒烟规范）。
const LOCAL_BASE_URL: &str = "http://127.0.0.1/v1";
const LOCAL_API_KEY: &str = "sk-redacted-for-open-source";
const LOCAL_MODEL: &str = "Qwen3.8-27B";

fn smoke_strategy() -> (Arc<CompactionStrategy>, Arc<Mutex<Vec<CompactionEvent>>>, PathBuf) {
    let provider: Arc<dyn Provider> = Arc::new(OpenAiClient::new(OpenAiConfig::new(
        LOCAL_BASE_URL,
        Some(LOCAL_API_KEY.into()),
    )));
    smoke_strategy_with(Arc::new(ProviderSummarizer::new(provider, LOCAL_MODEL)))
}

fn smoke_strategy_with(
    summarizer: Arc<dyn Compactor>,
) -> (Arc<CompactionStrategy>, Arc<Mutex<Vec<CompactionEvent>>>, PathBuf) {
    let events: Arc<Mutex<Vec<CompactionEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let emit_events = Arc::clone(&events);
    let emit: CompactionEmitter = Arc::new(move |e: &CompactionEvent| {
        emit_events.lock().unwrap().push(e.clone());
    });
    let persist: PersistFn = Arc::new(|p: &PersistedCompaction| {
        tracing::info!(?p, "smoke compaction persisted");
        "smoke-uuid".to_string()
    });
    // 显式阈值只下调：门控点 20K，避免为触发 167K 默认阈值构造超大负载
    //（摘要请求随负载放大，可能超出真实模型窗口）。窗口覆盖 100K 使保留窗
    // retain = 16K（默认 200K 窗 retain ≈28.8K 大于全史 ≈24K 会 exhausted
    // 无可折）；min_fold 3K 放行 ≈12Kt 折叠区间（默认 10K 亦可通过，显式写出）。
    let config = CompactionConfig {
        threshold_override: Some(20_000),
        window_override: Some(100_000),
        min_fold_tokens: 3_000,
        model: LOCAL_MODEL.into(),
        ..CompactionConfig::default()
    };
    let ws = std::env::temp_dir().join(format!(
        "ava_smoke_compaction_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&ws).expect("创建冒烟临时工作区失败");
    let strategy = Arc::new(CompactionStrategy::new(
        config,
        summarizer,
        CancellationToken::new(),
        emit,
        persist,
        0,
        ws.clone(),
        None,
        crate::compaction::static_resolver(),
    ));
    (strategy, events, ws)
}

/// 桩压缩器（固定摘要）：网关不可用时的管线断言验证（无 LLM 调用）。
struct FixedSummarizer {
    summary: String,
}

impl Compactor for FixedSummarizer {
    fn compact(
        &self,
        _messages: &[AgentMessage],
        /*ctx*/ _: &CompactionRequestContext,
    ) -> futures_util::future::BoxFuture<'_, Option<String>> {
        let summary = self.summary.clone();
        Box::pin(async move { Some(summary) })
    }
}

/// 非白名单工具结果（est = chars/2 口径；8K chars ≈ 4K token，micro 不清理；
/// 字符数低于 8192 裁剪阈值——E1 prune-first 不介入，估算越门控时强制走摘要管线）。
fn big_tool_result(chars: usize) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "smoke-call".into(),
        tool_name: "SmokeProbe".into(),
        content: vec![ContentBlock::Text { text: "x".repeat(chars) }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

/// 一轮「user → assistant → 工具结果」调研对话。
fn round(id: &str, chars: usize) -> Vec<AgentMessage> {
    vec![
        AgentMessage::user_text(format!("第 {id} 步：读取对应资料并记录要点。")),
        AgentMessage::Assistant(AssistantMessage::text(
            id,
            format!("已完成第 {id} 步资料读取，要点已整理。"),
        )),
        big_tool_result(chars),
    ]
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达（http://127.0.0.1）"]
async fn smoke_real_provider_auto_compaction() {
    let (strategy, events, _ws) = smoke_strategy();
    // 6 × 8K 工具结果 ≈ 24K 估算 token > 20K 门控点（8K 字符低于 8192 裁剪
    // 阈值，E1 prune-first 不介入；文本增量可忽略）。
    let mut messages = Vec::new();
    for id in ["一", "二", "三", "四", "五", "六"] {
        messages.extend(round(id, 8_000));
    }
    messages.push(AgentMessage::user_text("请汇总以上调研结论。"));

    let view = strategy.transform(messages.clone()).await;

    let events = events.lock().unwrap().clone();
    println!("events = {events:#?}");
    // 1) 门控触发：事件序列含 Start 且终态为 End{Completed}（成功路径唯一出口）。
    assert!(
        matches!(&events[..], [CompactionEvent::Start { .. }, ..]),
        "应先发 Start"
    );
    let finished = events.iter().find_map(|e| match e {
        CompactionEvent::End {
            outcome: CompactionOutcome::Completed,
            pre_compact_tokens,
            post_compact_tokens,
            messages_summarized,
            ..
        } => Some((*pre_compact_tokens, *post_compact_tokens, *messages_summarized)),
        _ => None,
    });
    let (pre, post, summarized) = finished.expect("自动压缩应成功 End{Completed}");
    println!("pre={pre} post={post} summarized={summarized}");
    assert!(pre >= 20_000, "触发前估算应达到门控点");
    assert!(post < 20_000, "压缩后估算应回落至门控点以下");
    assert!(summarized > 0, "应有消息被折叠");
    // 2) 边界提交并落盘。
    let boundary = strategy.lock_state().boundary.clone().expect("应建立压缩边界");
    assert_eq!(boundary.kind, BoundaryKind::Compacted);
    // 3) 视图收窄：折叠前缀 + 保留尾部，总长小于原史。
    assert!(view.len() < messages.len(), "视图应收窄：{} → {}", messages.len(), view.len());
    // 4) 折叠前缀后的独立估算 < 门控点（与 Finished.post 相互印证）。
    assert!(
        approx_messages_tokens(&view) < 20_000,
        "视图估算 {} 应低于门控点",
        approx_messages_tokens(&view)
    );
    // 5) 摘要为真实模型产物（非测试桩标记、非空壳）。
    let summary_text = view
        .first()
        .and_then(|m| match m {
            AgentMessage::User(u) => u.content.iter().find_map(|b| match b {
                InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
        .expect("视图首条应为压缩摘要 user 消息");
    println!("summary head = {}", summary_text.chars().take(200).collect::<String>());
    assert!(summary_text.chars().count() > 50, "摘要应为实质内容");
    assert!(!summary_text.contains("[compacted]"), "不得是测试桩");
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达（http://127.0.0.1）"]
async fn smoke_long_task_progressive_growth_compaction() {
    let (strategy, events, _ws) = smoke_strategy();

    // 长任务情景：agent loop 逐轮推进，每轮请求前调 transform 门控（与 harness
    // `LoopHooks.transform_context` 同构）。每轮追加 assistant（注入实测 usage，
    // 覆盖「usage 锚点 + trailing 本地估算」门控路径）+ 工具结果（≈4K est；
    // 8K 字符低于 8192 裁剪阈值，E1 prune-first 不介入）。
    let mut history = vec![AgentMessage::user_text("长任务：分多轮调研并逐步汇总。")];
    let mut events_len_per_round: Vec<usize> = Vec::new();
    for round in 1..=12usize {
        let view = strategy.transform(history.clone()).await;
        let est = approx_messages_tokens(&view);
        events_len_per_round.push(events.lock().unwrap().len());
        println!(
            "round {round:>2}: history={} view={} est={est} measure={:?}",
            history.len(),
            view.len(),
            strategy.measure().map(|m| m.used_tokens)
        );
        let mut assistant = AssistantMessage::text(
            LOCAL_MODEL,
            format!("第 {round} 轮：资料已读取，结论已记录。"),
        );
        // 实测 usage ≈ 本轮请求 prompt 侧总量（视图估算 + 系统开销）。
        assistant.usage = Usage {
            input_tokens: est.saturating_add(200),
            output_tokens: 60,
            cache_read: 0,
            cache_write: 0,
        };
        history.push(AgentMessage::Assistant(assistant));
        history.push(big_tool_result(8_000));
        history.push(AgentMessage::user_text(format!("继续第 {} 轮。", round + 1)));
    }

    let events = events.lock().unwrap().clone();
    // 1) 低水位轮不触发：前 3 轮（est ≈ 0/4.1K/8.2K）无任何压缩事件。
    assert!(
        events_len_per_round.iter().take(3).all(|&n| n == 0),
        "低水位轮不得触发压缩：{events_len_per_round:?}"
    );
    // 2) 无失败、无取消（End outcome 非 Completed）。
    assert!(
        !events.iter().any(|e| matches!(e, CompactionEvent::End { outcome: CompactionOutcome::Failed | CompactionOutcome::Cancelled, .. })),
        "长任务全程不应有压缩失败：{events:#?}"
    );
    // 3) 多次自动压缩：每轮 +6K est，门控点 20K → 全程至少两次触发。
    let finished: Vec<(u32, u32, usize)> = events
        .iter()
        .filter_map(|e| match e {
            CompactionEvent::End { outcome: CompactionOutcome::Completed, pre_compact_tokens, post_compact_tokens, messages_summarized, .. } => {
                Some((*pre_compact_tokens, *post_compact_tokens, *messages_summarized))
            }
            _ => None,
        })
        .collect();
    println!("finished = {finished:?}");
    assert!(finished.len() >= 2, "长任务应触发 ≥2 次自动压缩：{finished:?}");
    // 4) 每次触发均满足「pre 达标、post 回落、有消息折叠」。
    for (pre, post, summarized) in &finished {
        assert!(*pre >= 20_000, "触发前估算应达标：pre={pre}");
        assert!(*post < 20_000, "压缩后应回落：post={post}");
        assert!(*summarized > 0, "应有消息被折叠");
    }
    // 5) 边界存在且为 LLM 摘要压缩（多段折叠累积：二次折叠含首次摘要）。
    let boundary = strategy.lock_state().boundary.clone().expect("应存在压缩边界");
    assert_eq!(boundary.kind, BoundaryKind::Compacted);
    // 6) 终态视图仍有界：全史持续增长，视图估算保持在门控点以下。
    let final_view = strategy.transform(history.clone()).await;
    let final_est = approx_messages_tokens(&final_view);
    println!("final: history={} view={} est={final_est}", history.len(), final_view.len());
    assert!(final_est < 20_000, "终态视图估算应回落：{final_est}");
}

/// 含图片历史：ViewImage 读取 assets/arch.png（80K data URL 工具结果）+ 六条
/// 大文本工具结果推进估算越门控。折叠段含图片结果与读文件调用。
///
/// E1 prune-first：单图 est 20K 可被图片卸载直接入窗放行（不发 Start，不进
/// 管线）；叠加卸图后估算仍 ≥ 门控点的大文本（8K 字符低于裁剪阈值，prune 不
/// 介入）→ 卸载兜不住 → 强制进入摘要管线，验证折叠段图片消失与文件重注入。
fn image_history(image_url: &str) -> Vec<AgentMessage> {
    vec![
        AgentMessage::user_text("请查看 assets/arch.png 并分析模块划分。"),
        AgentMessage::Assistant(AssistantMessage {
            content: vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: "ViewImage".into(),
                input: serde_json::json!({ "path": "assets/arch.png" }),
            }],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            usage: Usage::default(),
            model: LOCAL_MODEL.into(),
        }),
        AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "t1".into(),
            tool_name: "ViewImage".into(),
            content: vec![
                ContentBlock::Image { image_url: image_url.to_string() },
                ContentBlock::Text { text: "图片内容：模块 A/B/C 自上而下布局。".into() },
            ],
            details: serde_json::Value::Null,
            is_error: false,
            added_tool_names: vec!["ViewImage".into()],
        }),
        big_tool_result(8_000),
        big_tool_result(8_000),
        big_tool_result(8_000),
        big_tool_result(8_000),
        big_tool_result(8_000),
        big_tool_result(8_000),
        AgentMessage::user_text("布局合理。继续分析依赖关系。"),
        AgentMessage::user_text("再补充性能考量。"),
    ]
}

/// 图片管线断言（与压缩器实现无关）：门控估算含图片、压缩后重注入、折叠段
/// 图片消失。`finished` = (pre, post, summarized)。
fn assert_image_pipeline(
    _strategy: &Arc<CompactionStrategy>,
    events: &[CompactionEvent],
    view: &[AgentMessage],
) -> (u32, u32, usize) {
    let (pre, post, summarized) = events
        .iter()
        .find_map(|e| match e {
            CompactionEvent::End {
                outcome: CompactionOutcome::Completed,
                pre_compact_tokens,
                post_compact_tokens,
                messages_summarized,
                ..
            } => Some((*pre_compact_tokens, *post_compact_tokens, *messages_summarized)),
            _ => None,
        })
        .expect("自动压缩应 End{Completed}");
    println!("pre={pre} post={post} summarized={summarized}");
    // 1) 门控估算含图片（单图 est 20K 已近门控点）。
    assert!(pre >= 20_000, "pre 应含图片估算：pre={pre}");
    assert!(post < 20_000, "压缩后应回落：post={post}");
    assert!(summarized > 0, "应有消息被折叠");
    // 2) 压缩后重注入：ViewImage 读取的文件以 <file> 文本注回（ava 输入模型
    // 无 file/图片块变体，重注入为文本形态）。
    let has_reinject = view.iter().any(|m| match m {
        AgentMessage::User(u) => u.content.iter().any(|b| match b {
            InputContentBlock::Text { text } => {
                text.contains(r#"<file path="assets/arch.png">"#)
                    && text.contains("arch diagram v1")
            }
            _ => false,
        }),
        _ => false,
    });
    assert!(has_reinject, "视图应含 arch.png 重注入消息");
    // 3) 折叠段原图片结果随折叠消失，不残留大 data URL。
    let image_gone = !view.iter().any(|m| match m {
        AgentMessage::ToolResult(tr) => tr
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { image_url } if image_url.len() > 50_000)),
        _ => false,
    });
    assert!(image_gone, "折叠段图片不应残留在视图");
    (pre, post, summarized)
}

/// 图片管线桩验证（无 LLM 调用，常规跑）：网关不可用时仍可验证图片相关管线。
#[tokio::test]
async fn image_pipeline_compaction_with_stub_summary() {
    let summarizer: Arc<dyn Compactor> = Arc::new(FixedSummarizer {
        summary: "模块 A/B/C 自上而下布局；依赖链 A→B→C；性能瓶颈集中在模块 B 的序列化路径。"
            .into(),
    });
    let (strategy, events, ws) = smoke_strategy_with(summarizer);
    // 重注入对象真实落盘：折叠段 ViewImage 读取的文件，压缩后重读当前内容。
    let asset_dir = ws.join("assets");
    std::fs::create_dir_all(&asset_dir).unwrap();
    std::fs::write(asset_dir.join("arch.png"), "arch diagram v1: modules A/B/C").unwrap();

    let history = image_history(&format!("data:image/png;base64,{}", "A".repeat(80_000)));
    let view = strategy.transform(history.clone()).await;
    let events = events.lock().unwrap().clone();
    assert_image_pipeline(&strategy, &events, &view);
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达（http://127.0.0.1）"]
async fn smoke_image_history_compaction_with_reinject() {
    let (strategy, events, ws) = smoke_strategy();
    // 重注入对象真实落盘：折叠段 ViewImage 读取的文件，压缩后重读当前内容。
    let asset_dir = ws.join("assets");
    std::fs::create_dir_all(&asset_dir).unwrap();
    std::fs::write(asset_dir.join("arch.png"), "arch diagram v1: modules A/B/C").unwrap();

    // 图片经工具结果块承载（80K data URL → est 20K，max(2048, bytes/4) 口径）。
    let history = image_history(&format!("data:image/png;base64,{}", "A".repeat(80_000)));
    let view = strategy.transform(history.clone()).await;

    let events = events.lock().unwrap().clone();
    println!("events = {events:#?}");
    // 1-3) 图片管线断言；真实摘要请求为纯文本（summarizer render 跳过图片块）。
    assert_image_pipeline(&strategy, &events, &view);
    let summary_text = view
        .first()
        .and_then(|m| match m {
            AgentMessage::User(u) => u.content.iter().find_map(|b| match b {
                InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
        .expect("视图首条应为压缩摘要 user 消息");
    println!("summary head = {}", summary_text.chars().take(200).collect::<String>());
    assert!(summary_text.chars().count() > 50, "摘要应为实质内容");
    assert!(!summary_text.contains("[compacted]"), "不得是测试桩");
}
