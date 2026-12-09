//! `strategy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 管线语义对齐 dsh：E1 确定性段（prune_tool_results → offload_images_until_fit，
//! 入窗即放行）→ 折叠段重试循环（select_fold_range 尾部圈定保留窗 → 摘要 → E2
//! 「摘要必须前进」判据 → 提交 → 重估，compaction_retries 轮）；溢出闩 retain=0
//! 强制全折；manual compact_now 全量折叠不套判据（救援语义）；无可折区间落零
//! 缩减终态（Start → End{Completed, summarized: 0}）。

#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use crate::compaction::window::WindowSource;
use crate::message::{AssistantMessage, ToolResultMessage};
use futures_util::future::BoxFuture;
use std::path::PathBuf;

/// 记录调用与返回的桩压缩器（响应可切换，供失败→恢复场景测试）。
struct SpySummarizer {
    calls: Mutex<Vec<Vec<String>>>,
    response: Mutex<Option<String>>,
}

impl SpySummarizer {
    fn failing() -> Arc<Self> {
        Self::with_response(None)
    }

    fn ok() -> Arc<Self> {
        Self::with_response(Some("[compacted] summary".into()))
    }

    fn with_response(response: Option<String>) -> Arc<Self> {
        Arc::new(Self { calls: Mutex::new(Vec::new()), response: Mutex::new(response) })
    }

    fn set_response(&self, response: Option<String>) {
        *self.response.lock().unwrap() = response;
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl Compactor for SpySummarizer {
    fn compact(
        &self,
        messages: &[AgentMessage],
        /*ctx*/ _: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        let texts: Vec<String> = messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::User(u) => u.content.iter().find_map(|b| match b {
                    InputContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                }),
                AgentMessage::ToolResult(tr) => tr.content.iter().find_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        self.calls.lock().unwrap().push(texts);
        let response = self.response.lock().unwrap().clone();
        Box::pin(async move { response })
    }
}

/// 门控桩：进入后等待释放信号（取消竞速测试用，确定性无 sleep）。
struct GatedSummarizer {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl Compactor for GatedSummarizer {
    fn compact(
        &self,
        _messages: &[AgentMessage],
        /*ctx*/ _: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        let entered = Arc::clone(&self.entered);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            entered.notify_one();
            release.notified().await;
            Some("[compacted] gated".into())
        })
    }
}

type Events = Arc<Mutex<Vec<CompactionEvent>>>;
type Persisted = Arc<Mutex<Vec<PersistedCompaction>>>;

struct Harness {
    strategy: Arc<CompactionStrategy>,
    events: Events,
    persisted: Persisted,
    summarizer: Arc<SpySummarizer>,
}

/// 构造策略：threshold_override 控制门控触发点；ws_root 指向测试临时目录
/// （重注入文件读取按需落盘，不存在时收集自然为 None）。
fn harness_ws(ws_root: PathBuf, config: CompactionConfig, summarizer: Arc<SpySummarizer>) -> Harness {
    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let persisted: Persisted = Arc::new(Mutex::new(Vec::new()));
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
    let mut config = config;
    config.model = "any-model".into();
    let summarizer_dyn: Arc<dyn Compactor> = summarizer.clone();
    let strategy = Arc::new(CompactionStrategy::new(
        config,
        summarizer_dyn,
        CancellationToken::new(),
        emit,
        persist,
        0,
        ws_root,
        None,
        crate::compaction::static_resolver(),
    ));
    Harness { strategy, events, persisted, summarizer }
}

fn harness(tag: &str, config: CompactionConfig, summarizer: Arc<SpySummarizer>) -> Harness {
    harness_ws(temp_ws(tag), config, summarizer)
}

fn temp_ws(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_strategy_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时工作区失败: {e}"));
    dir
}

fn config_with(threshold: u32) -> CompactionConfig {
    CompactionConfig {
        threshold_override: Some(threshold),
        ..CompactionConfig::default()
    }
}

fn big_tool_result(chars: usize) -> AgentMessage {
    big_tool_result_named("Echo", chars)
}

/// 工具名可指定（重注入收集按折叠区间内的工具调用扫描）。
fn big_tool_result_named(tool_name: &str, chars: usize) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "c1".into(),
        tool_name: tool_name.into(),
        content: vec![ContentBlock::Text { text: "x".repeat(chars) }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

/// 视图中摘要 user 消息文本（无边界时为 None）。
fn summary_text(view: &[AgentMessage]) -> Option<String> {
    view.first().and_then(|m| match m {
        AgentMessage::User(u) => u.content.iter().find_map(|b| match b {
            InputContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        }),
        _ => None,
    })
}

#[tokio::test]
async fn under_threshold_passes_through() {
    let h = harness("pass", config_with(100_000), SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("hi")];
    let view = h.strategy.transform(messages.clone()).await;
    assert_eq!(view, messages);
    assert_eq!(h.summarizer.call_count(), 0);
    assert!(h.events.lock().unwrap().is_empty());
    assert!(h.persisted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fold_resets_to_retain_window() {
    // 门槛算术：6 条 5_000 字符消息（各 ≈1_250 token）pre≈7_500 ≥ 100 触发；
    // 保留窗 = floor(20_000 × 0.16) = 3_200：尾部累计至 messages[3] 达 3_750 ≥
    // 3_200 → 折叠 [0..3)、保留 [3..6)；提交后 attempt 2 自新边界起重选区
    //（adjusted ≤ from → None）→ break，committed 收口返回。
    let mut config = config_with(100);
    config.window_override = Some(20_000);
    config.min_fold_tokens = 1_000;
    let h = harness("smem", config, SpySummarizer::ok());
    let messages = (0..6)
        .map(|i| AgentMessage::user_text(format!("m{i}{}", "a".repeat(5_000))))
        .collect::<Vec<_>>();
    let view = h.strategy.transform(messages.clone()).await;
    // 边界中移：折叠 [0..3)，保留窗口 [3..6)。
    let boundary = h.strategy.lock_state().boundary.clone().unwrap();
    assert_eq!(boundary.index, 3);
    assert_eq!(view.len(), 4);
    assert!(summary_text(&view).unwrap().contains("[compacted] summary"));
    // 摘要输入 = 视图前缀（3 条被折叠消息；无既有边界 → 全史坐标直通）。
    assert_eq!(h.summarizer.calls.lock().unwrap()[0].len(), 3);
    // 事件序列：Start → Summary（uuid 与 persist 同源）→ End（pre > post）。
    let events = h.events.lock().unwrap().clone();
    assert!(matches!(&events[..],
        [CompactionEvent::Start { .. },
         CompactionEvent::Summary { uuid, .. },
         CompactionEvent::End { outcome: CompactionOutcome::Completed, pre_compact_tokens, post_compact_tokens, .. }]
        if uuid == "test-uuid" && pre_compact_tokens > post_compact_tokens));
    // 落盘：payload 字段完整（boundary_tail = messages[2] 指纹；折叠计数 = 3）。
    let persisted = h.persisted.lock().unwrap();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].boundary, 3);
    assert_eq!(persisted[0].boundary_tail, message_boundary_tail(&messages[2]));
    assert_eq!(persisted[0].compaction_count, 1);
    assert_eq!(&*persisted[0].source, "auto");
    assert_eq!(persisted[0].messages_summarized, 3);
    assert_eq!(persisted[0].reinject, None);
}

#[tokio::test]
async fn no_foldable_range_finishes_unchanged() {
    // 整段装进保留窗（默认窗 retain = 32_000 远超消息总量 ≈2_000 token）→
    // 选区耗尽返回 None：零缩减终态（Start → End{Completed, summarized: 0}），
    // 不调压缩器、不推进边界、不落盘。
    let h = harness("auto", config_with(10), SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
        big_tool_result(2_000),
    ];
    let view = h.strategy.transform(messages.clone()).await;
    assert_eq!(view, messages, "无可折区间不得改动视图");
    assert_eq!(h.summarizer.call_count(), 0);
    assert!(h.strategy.lock_state().boundary.is_none());
    assert!(h.persisted.lock().unwrap().is_empty());
    let events = h.events.lock().unwrap().clone();
    assert!(matches!(&events[..],
        [CompactionEvent::Start { .. },
         CompactionEvent::End { outcome: CompactionOutcome::Completed, pre_compact_tokens, post_compact_tokens, messages_summarized, .. }]
        if pre_compact_tokens == post_compact_tokens && *messages_summarized == 0));
}

#[tokio::test]
async fn negative_gain_rejected_in_auto_full_fold() {
    // E2 前进判据（dsh replaceGeneration 语义）：retain = floor(2_000 × 0.16) =
    // 320，尾部累计越过孤儿 tool_result 修补 → cutoff=2，被折区间 [m0, tool]
    // ≈1_025 token；巨型摘要（6_000 字符 ≈1_500 token + 包裹模板）不小于被折
    // 区间 → 拒绝提交：视图不动、不落盘、Failed 终态、计熔断（重试节流交熔断阈值）。
    let mut config = config_with(10);
    config.window_override = Some(2_000);
    config.min_fold_tokens = 100;
    let summarizer = SpySummarizer::with_response(Some("y".repeat(6_000)));
    let h = harness("nogain", config, summarizer);
    let messages = vec![
        AgentMessage::user_text(format!("m0{}", "a".repeat(100))),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
    ];
    let view = h.strategy.transform(messages.clone()).await;
    assert_eq!(view, messages, "拒绝提交不得改动视图");
    assert!(h.strategy.lock_state().boundary.is_none(), "拒绝提交不得推进边界");
    assert!(h.persisted.lock().unwrap().is_empty(), "未前进的摘要不得落盘");
    assert_eq!(h.strategy.lock_state().consecutive_failures, 1);
    let events = h.events.lock().unwrap().clone();
    assert!(matches!(&events[..],
        [CompactionEvent::Start { source },
         CompactionEvent::End { outcome: CompactionOutcome::Failed, .. }]
        if **source == *"auto"));
}

#[tokio::test]
async fn manual_compact_bypasses_advance_criterion() {
    // 裁定：manual compact_now 是用户救援语义，不套「摘要必须前进」判据——
    // 同样巨型摘要仍提交（边界 = 末尾、source = manual、熔断清零）。
    let summarizer = SpySummarizer::with_response(Some("y".repeat(6_000)));
    let h = harness("manual-nogain", config_with(10), summarizer);
    let messages = vec![
        AgentMessage::user_text(format!("m0{}", "a".repeat(100))),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
    ];
    let summary = h.strategy.compact_now(&messages).await;
    assert_eq!(summary, Some("y".repeat(6_000)), "manual 负收益照常返回摘要");
    assert_eq!(h.strategy.lock_state().boundary.as_ref().unwrap().index, 3);
    let persisted = h.persisted.lock().unwrap();
    assert_eq!(persisted.len(), 1, "manual 不套判据照常落盘");
    assert_eq!(&*persisted[0].source, "manual");
    assert_eq!(h.strategy.lock_state().consecutive_failures, 0);
}

#[tokio::test]
async fn breaker_skips_pipeline_and_compact_now_forces_through() {
    let summarizer = SpySummarizer::failing();
    // window 2_000 → threshold min(10, 0)=0、retain 320：选区经孤儿修补 cutoff=2
    // （尾部 T 越出 len → 整组回退保留），每轮必达压缩器一次失败。
    let mut config = config_with(10);
    config.window_override = Some(2_000);
    config.min_fold_tokens = 100;
    let h = harness("breaker", config, Arc::clone(&summarizer));
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
        big_tool_result(2_000),
    ];
    // 两次失败：failures 1 → 2（阈值 3 未达）。
    let _ = h.strategy.transform(messages.clone()).await;
    let _ = h.strategy.transform(messages.clone()).await;
    assert_eq!(h.summarizer.call_count(), 2);
    // 请求照发（视图未压缩），失败已计熔断。
    assert_eq!(h.strategy.lock_state().consecutive_failures, 2);
    // 第三次：压缩器仍被调用（阈值 3），失败后达限。
    let _ = h.strategy.transform(messages.clone()).await;
    assert_eq!(h.summarizer.call_count(), 3);
    // 达限：管线跳过，不再调用压缩器。
    let _ = h.strategy.transform(messages.clone()).await;
    assert_eq!(h.summarizer.call_count(), 3);

    // 切换压缩器为成功响应；compact_now（Forced）越熔断，成功后熔断清零。
    summarizer.set_response(Some("[compacted] summary".into()));
    let summary = h.strategy.compact_now(&messages).await;
    assert_eq!(summary, Some("[compacted] summary".into()));
    assert_eq!(h.strategy.lock_state().consecutive_failures, 0);
    assert_eq!(&*h.persisted.lock().unwrap().last().unwrap().source, "manual");
    // 后续请求恢复管线：新增内容 + 新 user 后 auto 重新获得可折叠增量
    // （边界已覆盖旧史；新 T 落在 [boundary..新 user) 区间，cutoff=5）。
    let grown = [
        messages.clone(),
        vec![big_tool_result(2_000), AgentMessage::user_text("m2")],
    ]
    .concat();
    let _ = h.strategy.transform(grown).await;
    assert_eq!(h.summarizer.call_count(), 5);
}

#[tokio::test]
async fn zero_max_failures_disables_auto_compaction() {
    let mut config = config_with(10);
    config.max_consecutive_failures = 0;
    let h = harness("disabled", config, SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("m0"), big_tool_result(2_000)];
    let view = h.strategy.transform(messages.clone()).await;
    assert_eq!(view, messages);
    assert_eq!(h.summarizer.call_count(), 0);
}

#[tokio::test]
async fn cancel_race_emits_cancelled_without_failure() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let persisted: Persisted = Arc::new(Mutex::new(Vec::new()));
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
    let cancel = CancellationToken::new();
    // window 2_000 → retain 320 使选区成型（cutoff=2），必达门控压缩器。
    let mut config = config_with(10);
    config.window_override = Some(2_000);
    config.min_fold_tokens = 100;
    let strategy = Arc::new(CompactionStrategy::new(
        config,
        Arc::new(GatedSummarizer { entered: Arc::clone(&entered), release: Arc::clone(&release) }),
        cancel.clone(),
        emit,
        persist,
        0,
        temp_ws("cancel"),
        None,
        crate::compaction::static_resolver(),
    ));
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
    ];
    // spawn 轮询：Notify 许可只在 future 被 poll 时产生，主任务先 yield 才能等到 entered。
    let handle = {
        let strategy = Arc::clone(&strategy);
        let messages = messages.clone();
        tokio::spawn(async move { strategy.transform(messages).await })
    };
    entered.notified().await; // 压缩器已进入挂起点（确定性）
    cancel.cancel();
    let view = tokio::time::timeout(std::time::Duration::from_secs(1), handle)
        .await
        .expect("select 取消竞速后应返回")
        .expect("join 成功");
    // 返回未压缩视图；不计熔断失败；不落盘。
    assert_eq!(view, messages);
    assert_eq!(strategy.lock_state().consecutive_failures, 0);
    assert!(persisted.lock().unwrap().is_empty());
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(CompactionEvent::End { outcome: CompactionOutcome::Cancelled, .. })
    ));
}

#[tokio::test]
async fn stale_boundary_is_dropped_conservatively() {
    // 门槛算术：threshold = min(100, 0) = 0 恒触发；保留窗 = floor(150 × 0.16)
    // = 24：尾部累计至 messages[4] 达 25 ≥ 24 → 折叠 [0..4)、保留 [4..5)。
    let mut config = config_with(100);
    config.window_override = Some(150);
    config.min_fold_tokens = 10;
    let h = harness("stale", config, SpySummarizer::ok());
    // 第一轮：5 条消息 → 边界 index = 4。
    let long = (0..5)
        .map(|i| AgentMessage::user_text(format!("m{i}{}", "a".repeat(100))))
        .collect::<Vec<_>>();
    let _ = h.strategy.transform(long).await;
    assert_eq!(h.strategy.lock_state().boundary.as_ref().unwrap().index, 4);
    // 第二轮：上下文缩短（新会话语义），index 4 > len 2 → 守卫丢弃边界。
    let short = vec![AgentMessage::user_text("a"), AgentMessage::user_text("b")];
    let view = h.strategy.transform(short.clone()).await;
    assert_eq!(view, short, "失效边界应丢弃并回退全史");
    assert!(h.strategy.lock_state().boundary.is_none());
}

#[tokio::test]
async fn compact_now_folds_everything() {
    // manual compact_now 全量折叠（dsh compactNow 语义）：边界 = 末尾，不再
    // 先判保留窗资格——手动操作表达「压缩历史」的明确意图，auto 的保留窗
    // 复位会留下近期原文，与手动预期不符。
    let h = harness("manual-full", config_with(100_000), SpySummarizer::ok());
    let messages = (0..6)
        .map(|i| AgentMessage::user_text(format!("m{i}{}", "a".repeat(100))))
        .collect::<Vec<_>>();
    let summary = h.strategy.compact_now(&messages).await;
    assert!(summary.is_some());
    let boundary = h.strategy.lock_state().boundary.clone().unwrap();
    assert_eq!(boundary.index, 6, "manual 全量折叠：边界 = 末尾");
    assert_eq!(h.summarizer.calls.lock().unwrap()[0].len(), 6);
    assert_eq!(&*h.persisted.lock().unwrap()[0].source, "manual");
    assert_eq!(h.persisted.lock().unwrap()[0].messages_summarized, 6);
}

#[tokio::test]
async fn compact_now_folds_and_pins_last_user() {
    // 全量折叠（边界 = 末尾）；最后一条 user 已折入边界之前 → 视图头部合成
    // pinned user（D3）：模型在长压缩后仍直接看到当前任务请求原文。
    let h = harness("manual-pin", config_with(100_000), SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("m0"), AgentMessage::user_text("m1")];
    let summary = h.strategy.compact_now(&messages).await;
    assert!(summary.is_some());
    assert_eq!(h.strategy.lock_state().boundary.as_ref().unwrap().index, 2);
    // 下一请求视图立即折叠（即使远低于阈值）= [摘要 user, pinned "m1"]。
    let view = h.strategy.transform(messages).await;
    assert_eq!(view.len(), 2);
    assert!(summary_text(&view).unwrap().contains("[compacted] summary"));
    match &view[1] {
        AgentMessage::User(u) => {
            assert!(u.meta, "pinned user 以 meta 消息承载");
            assert!(u
                .content
                .iter()
                .any(|b| matches!(b, InputContentBlock::Text { text } if text == "m1")));
        }
        _ => panic!("视图第二位应为 pinned user"),
    }
}

#[tokio::test]
async fn commit_collects_reinject_and_view_restores_files() {
    // 折叠段含 ReadFile 调用 → 提交时重读文件当前内容随 payload 落盘；
    // 视图重建时在摘要 user 之后追加重注入 meta 消息（system-reminder 框架）。
    let ws = temp_ws("reinject");
    let file_path = ws.join("compact-note.txt");
    std::fs::write(&file_path, "REINJECT-MARKER: 独角兽弹班卓琴").unwrap_or_else(|e| panic!("落盘失败: {e}"));
    // window 250 → threshold min(10, 0)=0、retain 40：尾部累计至 ReadFile 结果
    // （400 字符 ≈200t）≥ 40，孤儿修补推进 → cutoff=3，折叠区间含该工具调用。
    let mut config = config_with(10);
    config.window_override = Some(250);
    config.min_fold_tokens = 10;
    let h = harness_ws(ws.clone(), config, SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text("read it"),
        AgentMessage::Assistant(crate::message::AssistantMessage {
            content: vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: "ReadFile".into(),
                input: serde_json::json!({ "path": file_path.to_string_lossy() }),
            }],
            stop_reason: crate::StopReason::ToolUse,
            error_message: None,
            usage: Default::default(),
            model: "m".into(),
        }),
        big_tool_result_named("ReadFile", 400),
        AgentMessage::user_text("go on"),
    ];
    let view = h.strategy.transform(messages.clone()).await;
    // 视图 = 摘要 user + 重注入 user + 保留段（最后一条 user）。
    assert_eq!(view.len(), 3);
    let reinject_text = match &view[1] {
        AgentMessage::User(u) => u
            .content
            .iter()
            .find_map(|b| match b {
                InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default(),
        _ => String::new(),
    };
    assert!(reinject_text.contains("REINJECT-MARKER"), "重注入消息应携带文件当前内容");
    // payload 随附件落盘；from_persisted 恢复后 build_view 同样追加。
    let persisted = h.persisted.lock().unwrap();
    let payload = &persisted[0];
    let att = payload.reinject.as_ref().expect("payload 应携带重注入附件");
    assert_eq!(att.files.len(), 1);
    assert_eq!(att.files[0].content, "REINJECT-MARKER: 独角兽弹班卓琴");
    let restored = CompactionState::from_persisted(payload, &messages).unwrap();
    assert_eq!(restored.reinject, payload.reinject.clone());
    drop(persisted);
    let _ = std::fs::remove_file(&file_path);
    let _ = std::fs::remove_dir(ws);
}

#[tokio::test]
async fn window_override_and_usage_snapshot() {
    // 高显式阈值不压制派生（min 只下调）：override 窗口 20_000 → 派生阈值
    // 20_000 − 16_384（摘要 headroom > AUTOCOMPACT_BUFFER）= 3_616 生效。
    let mut config = config_with(100_000);
    config.model = "any-model".into();
    let h = harness("window", config, SpySummarizer::ok());
    // 自愈窗口覆盖 → 阈值分母直通变更。
    h.strategy.set_window_override(20_000);
    assert_eq!(h.strategy.resolved_threshold(&h.strategy.lock_config()), 3_616);
    // 实测锚点（meter 采样）→ measure 单一出口占比。
    assert_eq!(h.strategy.measure(), None);
    h.strategy.replay_meter(&[MeterEvent::Sample { pressure_tokens: 10_000 }]);
    let usage = h.strategy.measure().unwrap();
    assert_eq!(usage.used_tokens, 10_000);
    assert_eq!(usage.max_tokens, 20_000);
    assert_eq!(usage.used_percent, 50);
}

// ---- 窗口契约（阶段 B：WindowResolution 种子 + register_window 登记）----

#[test]
fn window_resolution_drives_threshold_and_display() {
    let h = harness("win_contract", config_with(100_000), SpySummarizer::ok());
    // 未种子 → 显示分母走旧链（未知模型标称 200K）。
    assert_eq!(h.strategy.input_window("any-model"), 200_000);
    // 契约种子（显式 50K 总窗）→ 阈值 = 50K − 预留 20K − 摘要 headroom 16.4K = 13,616；
    // 显示分母 = 标称 50K 直读（不扣预留）。
    h.strategy
        .set_window_resolution("any-model", WindowResolution { window: 50_000, source: WindowSource::Explicit });
    assert_eq!(h.strategy.resolved_threshold(&h.strategy.lock_config()), 13_616);
    h.strategy.replay_meter(&[MeterEvent::Sample { pressure_tokens: 25_000 }]);
    let usage = h.strategy.measure().unwrap();
    assert_eq!(usage.max_tokens, 50_000);
    assert_eq!(usage.used_percent, 50);
    // measure 单出口绑定 config.model 的契约种子（旧「跨模型查询」分支已随
    // 出口收敛消解——消费点不再自持模型名）。
}

#[test]
fn window_override_beats_stored_resolution_for_display() {
    let h = harness("win_override_prio", config_with(100_000), SpySummarizer::ok());
    // 契约种子落定（stored 存在），override 前分母走 stored。
    h.strategy
        .set_window_resolution("any-model", WindowResolution { window: 50_000, source: WindowSource::Explicit });
    assert_eq!(h.strategy.display_window("any-model"), 50_000);
    // reactive 自愈真值写入后,UI 分母直通真值(与门控 resolved_input_window
    // 同优先级),不再被旧 stored 压制——修复「100% 假象」。
    h.strategy.set_window_override(229_376);
    assert_eq!(h.strategy.display_window("any-model"), 229_376);
    assert_eq!(h.strategy.input_window("any-model"), 229_376);
}

#[test]
fn register_window_dedups_until_record_changes() {
    let h = harness("win_register", config_with(100_000), SpySummarizer::ok());
    // 首次登记（未种子 → 就地重解析，未知模型走 Default 兜底）。
    let first = h.strategy.register_window("prov-a", "model-x").expect("首次应登记");
    assert_eq!(first.context.provider, "prov-a");
    assert_eq!(first.context.model, "model-x");
    assert_eq!(first.context.context_window, 200_000);
    assert_eq!(first.context.source, WindowSource::Default);
    // 同键重复 → 去重（None 零开销）。
    assert!(h.strategy.register_window("prov-a", "model-x").is_none());
    // provider 变化 → 重新登记。
    let second = h.strategy.register_window("prov-b", "model-x").expect("provider 变化应登记");
    assert_eq!(second.context.provider, "prov-b");
    // 显式种子覆盖后（窗口变化）→ 重新登记且来源为 Explicit。
    h.strategy
        .set_window_resolution("model-x", WindowResolution { window: 50_000, source: WindowSource::Explicit });
    let third = h.strategy.register_window("prov-b", "model-x").expect("窗口变化应登记");
    assert_eq!(third.context.context_window, 50_000);
    assert_eq!(third.context.source, WindowSource::Explicit);
    assert!(h.strategy.register_window("prov-b", "model-x").is_none());
}

#[test]
fn default_source_warns_once_per_model() {
    let h = harness("win_warn", config_with(100_000), SpySummarizer::ok());
    // Default 兜底：首次登记（告警留痕由宿主 tracing 承担，不再下发前端）。
    let first = h.strategy.register_window("prov-a", "model-x").expect("首次应登记");
    assert_eq!(first.context.source, WindowSource::Default);
    // 同模型第二次 → 记录去重（None）。
    assert!(h.strategy.register_window("prov-a", "model-x").is_none());
    // 换模型 → 新模型首次 Default 登记。
    let other = h.strategy.register_window("prov-a", "model-y").expect("新模型应登记");
    assert_eq!(other.context.source, WindowSource::Default);
}

#[tokio::test]
async fn transform_and_switch_update_measure_projection() {
    // F 单一出口：门控 transform 补记账面（无锚点 → 账本 + overhead 兜底）；
    // 整窗切换提交 Replace 后前移为压缩后规模。
    let h = harness("gate_estimate", config_with(100_000), SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text("hello"),
        big_tool_result(2_000),
        AgentMessage::user_text("world"),
    ];
    let view = h.strategy.transform(messages.clone()).await;
    assert_eq!(view.len(), messages.len(), "低于阈值放行不改视图");
    let est = h.strategy.measure().expect("补记后应有账面投影");
    let expected = estimate_context_tokens(
        &view,
        0,
        h.strategy.overhead_tokens.load(Ordering::Relaxed),
    );
    assert_eq!(est.used_tokens, expected);
    // 整窗切换：切换后占用前移为压缩后规模（仅交接 note，远小于原视图）。
    let handoff = Handoff { note: "note".into(), files: vec![] };
    let _ = h.strategy.commit_context_switch(&messages, &handoff);
    let switched = h.strategy.measure().expect("切换后应有投影");
    assert!(switched.used_tokens < est.used_tokens, "切换后投影应为压缩后规模");
}

// ---- 整窗切换（设计 §5.3）----

#[test]
fn commit_context_switch_folds_full_history() {
    let h = harness("ctx_switch", config_with(10), SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("m0"), AgentMessage::user_text("m1")];
    let handoff = Handoff {
        note: "1) Intent: continue task".into(),
        files: vec!["src/lib.rs".into()],
    };
    let payload = h.strategy.commit_context_switch(&messages, &handoff);
    // 边界 = 全史长度，kind = Handoff，summary = handoff_message 渲染产物。
    assert_eq!(
        h.strategy.lock_state().boundary.clone(),
        Some(Boundary {
            summary: handoff_message(&handoff.note, &handoff.files),
            index: 2,
            kind: BoundaryKind::Handoff,
            tail: message_boundary_tail(&messages[1]),
        })
    );
    // payload 单源返回（落盘由宿主单写——persist 回调不触发）。
    assert_eq!(payload.note, handoff.note);
    assert_eq!(payload.files, handoff.files);
    assert_eq!(payload.boundary, 2);
    assert_eq!(payload.boundary_tail, message_boundary_tail(&messages[1]));
    assert!(payload.post_tokens > 0);
    assert!(h.persisted.lock().unwrap().is_empty());
    // 切换后占用可测（账面 Replace 投影）+ 代数推进（切换计 1）。
    assert!(h.strategy.measure().is_some());
    assert_eq!(h.strategy.boundary_generation(), 1);
    // 不发压缩事件：new_context 整窗切换非压缩管线，无 Start 的 End 违反
    // bracket 配对（§6.5 停发；占用刷新由紧随 usage_updated 覆盖）。
    assert!(h.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn commit_context_switch_view_is_note_only() {
    // 高阈值：切换视图（note 文本）不触发压缩管线（门控放行，纯 build_view）。
    let h = harness("ctx_view", config_with(u32::MAX), SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
    ];
    let handoff = Handoff {
        note: "handoff note body".into(),
        files: vec!["a.rs".into(), "b.rs".into()],
    };
    let _ = h.strategy.commit_context_switch(&messages, &handoff);
    // 下窗请求视图 = [交接 user]（边界 = 全史长度 → 边界后无内容；reinject 恒 None）。
    let view = h.strategy.transform(messages).await;
    assert_eq!(view.len(), 1);
    let text = summary_text(&view).unwrap_or_default();
    assert!(text.contains("handoff note body"));
    assert!(text.contains("- a.rs"));
    // 交接模板不套压缩包裹语（D7 分流）。
    assert!(!text.contains("ran out of context"));
}

#[test]
fn from_handoff_rebuilds_and_validates_fingerprint() {
    let messages = vec![AgentMessage::user_text("m0"), AgentMessage::user_text("m1")];
    let payload = PersistedContextSwitch {
        note: "note".into(),
        files: vec!["f.rs".into()],
        boundary: 2,
        boundary_tail: message_boundary_tail(&messages[1]),
        post_tokens: 12,
        switched_at: "2026-10-11T00:00:00+00:00".into(),
    };
    let state = CompactionState::from_handoff(&payload, &messages).unwrap();
    assert_eq!(
        state.boundary(),
        Some(&Boundary {
            summary: handoff_message("note", &["f.rs".to_string()]),
            index: 2,
            kind: BoundaryKind::Handoff,
            tail: message_boundary_tail(&messages[1]),
        })
    );
    assert_eq!(state.context_switch_count, 1);
    assert_eq!(state.reinject, None);
    // 指纹不符 / 越界 / 0 → None（保守回退全史）。
    let mismatched = PersistedContextSwitch { boundary_tail: "wrong".into(), ..payload.clone() };
    assert_eq!(CompactionState::from_handoff(&mismatched, &messages), None);
    let out_of_bounds = PersistedContextSwitch { boundary: 3, ..payload.clone() };
    assert_eq!(CompactionState::from_handoff(&out_of_bounds, &messages), None);
    let zero = PersistedContextSwitch { boundary: 0, ..payload };
    assert_eq!(CompactionState::from_handoff(&zero, &messages), None);
}

#[tokio::test]
async fn boundary_generation_sums_switch_and_compaction() {
    // window 2_000 → retain 320 圈定 cutoff=2（无覆盖时整段装进默认保留窗 →
    // 零缩减终态，generation 不动）。
    let mut config = config_with(10);
    config.window_override = Some(2_000);
    config.min_fold_tokens = 100;
    let h = harness("ctx_gen", config, SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
    ];
    // 压缩提交 +1。
    let _ = h.strategy.transform(messages.clone()).await;
    assert_eq!(h.strategy.boundary_generation(), 1);
    // 切换提交 +1（累计求和）。
    let handoff = Handoff { note: "n".into(), files: Vec::new() };
    let _ = h.strategy.commit_context_switch(&messages, &handoff);
    assert_eq!(h.strategy.boundary_generation(), 2);
}

#[test]
fn from_persisted_validates_fingerprint_and_bounds() {
    let messages = vec![
        AgentMessage::user_text("m0"),
        AgentMessage::user_text("m1"),
        AgentMessage::user_text("m2"),
    ];
    let payload = PersistedCompaction {
        summary: "s".into(),
        boundary: 2,
        boundary_tail: message_boundary_tail(&messages[1]),
        source: Arc::from("auto"),
        compaction_count: 1,
        pre_tokens: 100,
        post_tokens: 10,
        compacted_at: "2026-09-28T00:00:00+00:00".into(),
        messages_summarized: 2,
        reinject: None,
    };
    // 指纹匹配 → 带边界的初始状态。
    let state = CompactionState::from_persisted(&payload, &messages).unwrap();
    assert_eq!(
        state.boundary(),
        Some(&Boundary {
            summary: "s".into(),
            index: 2,
            kind: BoundaryKind::Compacted,
            tail: message_boundary_tail(&messages[1]),
        })
    );
    assert_eq!(state.compaction_count, 1);
    assert_eq!(state.reinject, None);
    // 带附件 payload → 状态恢复重注入附件。
    let with_attachment = PersistedCompaction {
        reinject: Some(ReinjectAttachment {
            files: vec![crate::compaction::ReinjectFile {
                path: "a.txt".into(),
                content: "content".into(),
            }],
            plan: None,
        }),
        ..payload.clone()
    };
    let restored = CompactionState::from_persisted(&with_attachment, &messages).unwrap();
    assert_eq!(restored.reinject, with_attachment.reinject);
    // 序数错位（指纹不符）→ None。
    let mismatched = PersistedCompaction { boundary_tail: "wrong".into(), ..payload.clone() };
    assert_eq!(CompactionState::from_persisted(&mismatched, &messages), None);
    // 越界 → None。
    let out_of_bounds = PersistedCompaction { boundary: 4, ..payload.clone() };
    assert_eq!(CompactionState::from_persisted(&out_of_bounds, &messages), None);
    // 0 → None。
    let zero = PersistedCompaction { boundary: 0, ..payload };
    assert_eq!(CompactionState::from_persisted(&zero, &messages), None);
}

#[tokio::test]
async fn failure_and_cancel_do_not_persist() {
    // 失败路径：persist 空、Failed 事件（window 2_000 使选区成型、必达压缩器）。
    let mut config = config_with(10);
    config.window_override = Some(2_000);
    config.min_fold_tokens = 100;
    let h = harness("nofail", config, SpySummarizer::failing());
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(2_000),
        AgentMessage::user_text("m1"),
    ];
    let _ = h.strategy.transform(messages).await;
    assert!(h.persisted.lock().unwrap().is_empty());
    assert!(matches!(
        h.events.lock().unwrap().last(),
        Some(CompactionEvent::End { outcome: CompactionOutcome::Failed, .. })
    ));
}

#[tokio::test]
async fn overflow_latch_forces_pipeline_once_then_clears() {
    // 未超限时 Measured 门控放行（不进管线、不调压缩器）。
    // m0 放大（≈100 token）：保证折叠区间账面价压过摘要价（E2 前进判据放行提交）。
    let h = harness("overflow", config_with(u32::MAX), SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text(format!("m0{}", "a".repeat(400))),
        AgentMessage::user_text("m1"),
    ];
    let view = h.strategy.transform(messages.clone()).await;
    assert_eq!(h.summarizer.call_count(), 0, "未超限应放行");
    assert!(
        summary_text(&view).is_some_and(|t| t.starts_with("m0")),
        "放行视图应保持原样"
    );

    // 自愈置闩：即使未超限也强制走压缩管线（估算口径可能低估，不能依赖
    // Measured 判定放行——对齐 dsh maxOverflowRetries 的下一请求语义）。
    h.strategy.mark_overflow();
    let view = h.strategy.transform(messages.clone()).await;
    assert!(h.summarizer.call_count() >= 1, "溢出闩应强制进入压缩管线");
    assert!(summary_text(&view).is_some(), "压缩提交后视图首位应为摘要 user");

    // 闩一次性：消费后未超限恢复放行，不再重复触发管线。
    let count = h.summarizer.call_count();
    let _ = h.strategy.transform(messages.clone()).await;
    assert_eq!(h.summarizer.call_count(), count, "闩已消费，未超限应恢复放行");
}

// ---- 溢出自愈前置（dsh compactIfNeeded bypass 语义）：确定性裁剪先行、摘要管线兜后 ----

use crate::compaction::prune::{
    IMAGE_OFFLOAD_PLACEHOLDER, PRUNE_HEAD_CHARS, PRUNE_MARKER, PRUNE_TAIL_CHARS,
};

/// 工具结果各文本块字符数。
fn text_block_sizes(msg: &AgentMessage) -> Vec<usize> {
    match msg {
        AgentMessage::ToolResult(tr) => tr
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.chars().count()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn image_tool_result(call_id: &str, url: String) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: call_id.into(),
        tool_name: "ViewImage".into(),
        content: vec![ContentBlock::Image { image_url: url }],
        details: serde_json::Value::Null,
        is_error: false,
        added_tool_names: Vec::new(),
    })
}

#[tokio::test]
async fn overflow_prune_fits_returns_view_without_pipeline() {
    // 20_000 字符非白名单结果 ≈ 10_000 token 估算；溢出闩消费 → prune 裁剪为
    // head+marker+tail（≈2_600 token）入窗即放行：不调压缩器、不进摘要管线
    //（无 Start——dsh「prune 即 durable progress、直接 retry」）；D6 裁剪
    // 发布轻量 Prune 事件（无 Start/终态义务，不变量不受影响）。
    let h = harness("ovl-prune", config_with(7_000), SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("hi"), big_tool_result(20_000)];
    h.strategy.mark_overflow();
    let view = h.strategy.transform(messages).await;
    assert_eq!(
        text_block_sizes(&view[1]),
        vec![PRUNE_HEAD_CHARS, PRUNE_MARKER.chars().count(), PRUNE_TAIL_CHARS]
    );
    assert_eq!(h.summarizer.call_count(), 0, "prune 入窗即放行，不落摘要");
    let events = h.events.lock().unwrap().clone();
    assert!(
        matches!(&events[..], [CompactionEvent::Prune { count: 1, tokens_saved }] if *tokens_saved > 0),
        "事件 = 单条 Prune: {events:?}"
    );
    assert!(h.strategy.lock_state().boundary.is_none());
}

#[tokio::test]
async fn pressure_gate_resolves_via_prune_without_pipeline() {
    // E1：prune-first 与触发源解耦——pressure 阈值触发（无溢出闩）同样先确定性
    // 裁剪：20_000 字符非白名单结果 ≈10_000 token ≥ 7_000 触发门控 → prune 裁剪
    // 为 head+marker+tail（≈2_600 token）入窗即放行；不调压缩器、无边界。
    let h = harness("pressure-prune", config_with(7_000), SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("hi"), big_tool_result(20_000)];
    let view = h.strategy.transform(messages).await;
    assert_eq!(
        text_block_sizes(&view[1]),
        vec![PRUNE_HEAD_CHARS, PRUNE_MARKER.chars().count(), PRUNE_TAIL_CHARS]
    );
    assert_eq!(h.summarizer.call_count(), 0, "pressure 路径 prune 入窗即放行，不落摘要");
    let events = h.events.lock().unwrap().clone();
    assert!(
        matches!(&events[..], [CompactionEvent::Prune { count: 1, tokens_saved }] if *tokens_saved > 0),
        "事件 = 单条 Prune: {events:?}"
    );
    assert!(h.strategy.lock_state().boundary.is_none());
}

#[tokio::test]
async fn prune_is_durable_across_transforms() {
    // D5 幂等 + durable prune（2026-10-15 div 400 复盘修正）：裁剪经
    // `pruned_overrides` 持久化后，视图重建不再从全史回弹——次轮 transform
    // 的视图恒为已裁形态，账面扣减持久（不再 reconcile 回原价），幂等键保证
    // 不重复扣账、不重复发布。
    let h = harness("prune-idem", config_with(7_000), SpySummarizer::ok());
    let surface: Arc<Mutex<Vec<MeterEvent>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let sink = Arc::clone(&surface);
        h.strategy.set_surface_persist(Arc::new(move |events: &[MeterEvent]| {
            sink.lock().unwrap().extend(events.iter().cloned());
        }));
    }
    let messages = vec![AgentMessage::user_text("hi"), big_tool_result(20_000)];
    let m0_price = approx_message_tokens(&messages[0]);
    let full_price = approx_message_tokens(&messages[1]);
    let view1 = h.strategy.transform(messages.clone()).await;
    let view2 = h.strategy.transform(messages).await;
    assert_eq!(view2, view1, "覆盖应用：下轮视图恒为已裁形态（不回弹）");
    let pruned: Vec<(u64, u32)> = surface
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            MeterEvent::Pruned { seq, price } => Some((*seq, *price)),
            _ => None,
        })
        .collect();
    assert_eq!(pruned.len(), 1, "恰一条首轮扣减：次轮幂等（不恢复原价、不重复扣）");
    assert_eq!(pruned[0].0, 1, "扣减针对 seq 1");
    assert!(pruned[0].1 < full_price, "扣减价为裁剪后价");
    let pruned_price = approx_message_tokens(&view1[1]);
    assert_eq!(
        h.strategy.projected_tokens(0),
        m0_price + pruned_price,
        "账面 = 已裁视图口径（durable，不回弹）"
    );
    assert_eq!(h.summarizer.call_count(), 0);
}

#[tokio::test]
async fn replay_rebuilds_pruned_overrides_from_history() {
    // 重启恢复路径：meter 重放恢复账本与 `pruned_seqs`（D5 幂等键跨进程存活），
    // `pruned_overrides` 空表由 transform 前的 `ensure_pruned_overrides` 自全史
    // 确定性重放补齐（`replay_prune` 同一规则）——视图恒为已裁形态、prune 幂等
    // 零重复扣减；reconcile 按覆盖形态对账（重放价与覆盖形态精确一致时零事件）。
    let h = harness("prune-replay", config_with(7_000), SpySummarizer::ok());
    let surface: Arc<Mutex<Vec<MeterEvent>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let sink = Arc::clone(&surface);
        h.strategy.set_surface_persist(Arc::new(move |events: &[MeterEvent]| {
            sink.lock().unwrap().extend(events.iter().cloned());
        }));
    }
    let messages = vec![AgentMessage::user_text("hi"), big_tool_result(20_000)];
    let m0_price = approx_message_tokens(&messages[0]);
    let full_price = approx_message_tokens(&messages[1]);
    let pruned_price = approx_message_tokens(&replay_prune(&messages[1]).unwrap());
    h.strategy.replay_meter(&[
        MeterEvent::Append { seq: 0, price: m0_price },
        MeterEvent::Append { seq: 1, price: full_price },
        MeterEvent::Pruned { seq: 1, price: pruned_price },
    ]);
    let view = h.strategy.transform(messages).await;
    assert_eq!(
        text_block_sizes(&view[1]),
        vec![PRUNE_HEAD_CHARS, PRUNE_MARKER.chars().count(), PRUNE_TAIL_CHARS],
        "覆盖重放：视图恒为已裁形态（不回弹全史）"
    );
    assert!(
        !surface
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, MeterEvent::Pruned { .. })),
        "覆盖已恢复：幂等不重复扣、reconcile 零事件"
    );
    assert!(h.events.lock().unwrap().is_empty(), "不重复发布 Prune");
    assert_eq!(h.strategy.projected_tokens(0), m0_price + pruned_price, "账面 = 已裁视图口径");
}

#[tokio::test]
async fn overflow_offloads_oldest_image_until_fit() {
    // 单图 data URL ≈ 20_005 token；阈值 25_000：卸载最老一条后入窗收手，
    // 最新一条图片保留（从最老开始逐条卸载）。
    let h = harness("ovl-img", config_with(25_000), SpySummarizer::ok());
    let big_url = format!("data:image/png;base64,{}", "A".repeat(80_000));
    let messages = vec![
        AgentMessage::user_text("hi"),
        image_tool_result("c-img-1", big_url.clone()),
        image_tool_result("c-img-2", big_url),
    ];
    let original = messages.clone();
    h.strategy.mark_overflow();
    let view = h.strategy.transform(messages).await;
    assert_eq!(
        text_block_sizes(&view[1]),
        vec![IMAGE_OFFLOAD_PLACEHOLDER.chars().count()],
        "最老一条图片卸载为占位文本"
    );
    assert_eq!(view[2], original[2], "入窗后最新一条图片保留");
    assert_eq!(h.summarizer.call_count(), 0);
    // durable offload：卸载入账并发 Prune 事件（下轮覆盖应用，图片不回弹）。
    assert!(
        matches!(&h.events.lock().unwrap()[..], [CompactionEvent::Prune { count: 1, .. }]),
        "事件 = 单条 Prune: {:?}",
        h.events.lock().unwrap()
    );
    assert!(h.strategy.lock_state().boundary.is_none());
}

// ---- 阶段 A1b：表面账本接线（meter_gate shadow 门控 / Append 补记 / Replace 差价）----

#[tokio::test]
async fn meter_gate_off_keeps_legacy_estimate() {
    // flag 关（默认）：门控走旧口径（usage 锚点式），账本照常入账——measure
    // 单出口不依赖 flag，投影与旧本地估算同源。
    let h = harness("meter-off", config_with(100_000), SpySummarizer::ok());
    let messages = vec![AgentMessage::user_text("hello world")];
    let view = h.strategy.transform(messages).await;
    assert_eq!(
        h.strategy.measure().map(|m| m.used_tokens),
        Some(estimate_context_tokens(&view, 0, 0))
    );
}

#[tokio::test]
async fn meter_gate_on_projects_from_ledger() {
    // 冷账本无锚点：首轮投影 = overhead(0) + 账本绝对值；assistant 结算
    // （sink 接线同形：先采样后入账）后投影 = 实测锚点 + 账面增量。
    let mut config = config_with(100_000);
    config.meter_gate = true;
    let h = harness("meter-on", config, SpySummarizer::ok());
    let user = AgentMessage::user_text("hello world");
    let view = h.strategy.transform(vec![user.clone()]).await;
    assert_eq!(view, vec![user.clone()], "未超限放行，视图不变");
    assert_eq!(
        h.strategy.measure().map(|m| m.used_tokens),
        Some(approx_message_tokens(&user)),
        "无锚点投影 = 账本绝对值"
    );

    let mut a = AssistantMessage::text("m", "ok");
    a.usage = Usage { input_tokens: 500, output_tokens: 10, cache_read: 0, cache_write: 0 };
    let tool = big_tool_result(64);
    h.strategy.record_assistant(&AgentMessage::Assistant(a.clone()), &a.usage);
    let _ = h
        .strategy
        .transform(vec![user, AgentMessage::Assistant(a.clone()), tool.clone()])
        .await;
    let expected = 500u32
        + approx_message_tokens(&AgentMessage::Assistant(a))
        + approx_message_tokens(&tool);
    assert_eq!(
        h.strategy.measure().map(|m| m.used_tokens),
        Some(expected),
        "锚点投影 = 实测 prompt（500）+ assistant/工具结果影子价"
    );
}

#[tokio::test]
async fn meter_gate_replace_drops_projection_on_commit() {
    // 全量折叠提交瞬间（验收②）：Replace 差价入账，投影 = 保留段 + 摘要价，
    // 无需等待下一响应实测。首条 user 放大（≈106 token）：折叠区间账面价须压过
    // 摘要价（E2 前进判据放行提交）；window 20 → retain 3 圈定 cutoff=3
    // （保留段仅 [跟进]，经孤儿修补推进）。
    let mut config = config_with(1);
    config.meter_gate = true;
    config.window_override = Some(20);
    config.min_fold_tokens = 10;
    let h = harness("meter-replace", config, SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text(format!("任务背景：{}", "a".repeat(400))),
        AgentMessage::Assistant(AssistantMessage::text("m", "好")),
        big_tool_result(64),
        AgentMessage::user_text("跟进"),
    ];
    let _ = h.strategy.transform(messages).await;
    assert_eq!(h.persisted.lock().unwrap().len(), 1, "全量折叠已提交");
    let p_tail = approx_message_tokens(&AgentMessage::user_text("跟进"));
    let expected = p_tail + summary_price_of("[compacted] summary", BoundaryKind::Compacted);
    assert_eq!(
        h.strategy.lock_meter().projected(),
        expected,
        "账面 = 被替换段清零 + 摘要价 + 保留段"
    );
}

#[tokio::test]
async fn meter_cold_start_seeds_boundary_prefix() {
    // 恢复会话带边界（账本冷）：首次门控补记全史后立即 Replace 摘要前缀，
    // 无锚点投影 = 摘要价 + 保留段价，与恢复后真实请求同形（裁定②最低对齐）。
    let mut config = config_with(100_000);
    config.meter_gate = true;
    let h = harness("meter-cold", config, SpySummarizer::ok());
    h.strategy.restore_state(CompactionState {
        boundary: Some(Boundary {
            summary: "旧事摘要".into(),
            index: 2,
            kind: BoundaryKind::Compacted,
            tail: message_boundary_tail(&AgentMessage::user_text("旧二")),
        }),
        ..CompactionState::default()
    });
    let messages = vec![
        AgentMessage::user_text("旧一"),
        AgentMessage::user_text("旧二"),
        AgentMessage::user_text("新请求"),
    ];
    let view = h.strategy.transform(messages).await;
    assert_eq!(view.len(), 2, "视图 = [摘要 user, 保留段]");
    let expected = summary_price_of("旧事摘要", BoundaryKind::Compacted)
        + approx_message_tokens(&AgentMessage::user_text("新请求"));
    assert_eq!(h.strategy.measure().map(|m| m.used_tokens), Some(expected));
}

// ---- 账面对账（dsh durable prune 语义在「全史不动」视图模型下的等价实现）----

#[tokio::test]
async fn prune_projection_matches_sent_view() {
    // 事故回归（2026-10-15 div 400）：门控投影必须 = 发送载荷口径。durable
    // prune 后视图恒为已裁形态——无锚点投影（账本绝对值）与实际视图 shadow
    // 价合计逐轮一致，不再出现「投影 84K、发送 122K」的脱节（旧实现视图回弹
    // 全史 + reconcile 恢复原价，锚点冻结在裁剪视图实测上 → 投影系统性低估
    // → 超窗 400 → Error 不采样 → 死循环）。
    // window 20_000 → 阈值 7_000：30K 字符工具结果（≈7.5K tokens）超阈，
    // prune 裁剪入窗放行；同消息重放（= 视图重建）后投影与视图仍同口径。
    let mut config = config_with(7_000);
    config.window_override = Some(20_000);
    let h = harness("reconcile", config, SpySummarizer::ok());
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(30_000),
        AgentMessage::user_text("m1"),
    ];
    let view1 = h.strategy.transform(messages.clone()).await;
    let pruned_text: String = match &view1[1] {
        AgentMessage::ToolResult(tr) => tr
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        _ => panic!("应为大工具结果"),
    };
    assert!(pruned_text.contains(crate::compaction::prune::PRUNE_MARKER), "首轮应裁剪放行");
    assert!(h.persisted.lock().unwrap().is_empty(), "prune 放行不进摘要折叠");
    let view_total = view1
        .iter()
        .map(approx_message_tokens)
        .sum::<u32>();
    assert_eq!(h.strategy.projected_tokens(0), view_total, "投影 = 发送视图口径（durable 后恒成立）");
    // 次轮（同消息重放 = 视图重建）：视图不回弹，投影仍与视图一致。
    let view2 = h.strategy.transform(messages).await;
    assert_eq!(view2, view1, "覆盖应用：视图重建后恒为已裁形态（幂等）");
    let view_total2 = view2.iter().map(approx_message_tokens).sum::<u32>();
    assert_eq!(h.strategy.projected_tokens(0), view_total2, "次轮投影仍 = 发送视图口径");
}

#[tokio::test]
async fn offload_debits_ledger_and_persists_override() {
    // durable offload（M1'）：图片卸载入账（Pruned 事件重定价）+ 写覆盖——
    // 下轮 build_view 应用覆盖，图片不回弹；账面 = 卸载形态口径（est 判定与
    // 发送载荷同源，不再系统性低估）。旧「卸载不入账」（2026-10-11 复盘临时
    // 修正）由本测试取代。
    let mut config = config_with(7_000);
    config.window_override = Some(20_000);
    let h = harness("offload", config, SpySummarizer::ok());
    let surface: Arc<Mutex<Vec<MeterEvent>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let sink = Arc::clone(&surface);
        h.strategy.set_surface_persist(Arc::new(move |events: &[MeterEvent]| {
            sink.lock().unwrap().extend(events.iter().cloned());
        }));
    }
    let messages = vec![
        AgentMessage::user_text("m0"),
        AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "Shot".into(),
            content: vec![ContentBlock::Image {
                image_url: format!("data:image/png;base64,{}", "A".repeat(40_000)),
            }],
            details: serde_json::Value::Null,
            is_error: false,
            added_tool_names: Vec::new(),
        }),
    ];
    let m0_price = approx_message_tokens(&messages[0]);
    let view1 = h.strategy.transform(messages.clone()).await;
    let offloaded = match &view1[1] {
        AgentMessage::ToolResult(tr) => tr.content.iter().any(|b| match b {
            ContentBlock::Text { text } => text == crate::compaction::prune::IMAGE_OFFLOAD_PLACEHOLDER,
            _ => false,
        }),
        _ => false,
    };
    assert!(offloaded, "图片应被卸载为占位文本");
    let offload_price = approx_message_tokens(&view1[1]);
    let pruned: Vec<(u64, u32)> = surface
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            MeterEvent::Pruned { seq, price } => Some((*seq, *price)),
            _ => None,
        })
        .collect();
    assert_eq!(pruned, vec![(1, offload_price)], "卸载 seq-keyed 入账（重定价为卸载形态价）");
    assert_eq!(h.strategy.projected_tokens(0), m0_price + offload_price, "账面 = 卸载形态口径");
    // 次轮：覆盖应用，图片不回弹，账面口径不变。
    let view2 = h.strategy.transform(messages).await;
    assert_eq!(view2, view1, "覆盖应用：下轮视图恒为已卸形态（不回弹）");
    assert_eq!(h.strategy.projected_tokens(0), m0_price + offload_price, "账面持久（不回弹）");
}

// ---- 视图坐标映射（visible_seqs_of：裁剪明细 view→seq 的共用数据源）----

#[test]
fn visible_seqs_of_maps_boundary_headers() {
    let messages = vec![
        AgentMessage::user_text("m0"),
        big_tool_result(100),
        AgentMessage::user_text("m1"),
        big_tool_result(200),
    ];
    // 无边界：header 0，全量 seq。
    assert_eq!(visible_seqs_of(&messages, None, false, false), (0, vec![0, 1, 2, 3]));
    // 有边界 index=2：header 1（摘要占位），可见 seq 从 2 起。
    assert_eq!(visible_seqs_of(&messages, Some(2), false, false), (1, vec![2, 3]));
    // 重注入 + pinned 各占一位 header（明细索引减 header 才索引可见 seq）。
    assert_eq!(visible_seqs_of(&messages, Some(2), true, true), (3, vec![2, 3]));
    // 边界越界（指纹重定位失败回退全史）：按无边界处理。
    assert_eq!(visible_seqs_of(&messages, Some(9), false, false), (0, vec![0, 1, 2, 3]));
}

// ---- 边界指纹重定位（对齐 dsh 按消息身份定位边界，位置坐标只是缓存）----

#[tokio::test]
async fn boundary_relocates_by_tail_fingerprint_when_chain_shifts() {
    let h = harness("relocate", config_with(100_000), SpySummarizer::ok());
    let m1 = AgentMessage::user_text("m1");
    h.strategy.restore_state(CompactionState {
        boundary: Some(Boundary {
            summary: "摘要".into(),
            index: 2,
            kind: BoundaryKind::Compacted,
            tail: message_boundary_tail(&m1),
        }),
        ..CompactionState::default()
    });
    // 活跃链组成变化（边界前多出 m0b）：位置坐标失效 → 按 tail 指纹重定位。
    let shifted = vec![
        AgentMessage::user_text("m0"),
        AgentMessage::user_text("m0b"),
        m1,
        AgentMessage::user_text("m2"),
    ];
    let view = h.strategy.transform(shifted).await;
    assert_eq!(
        h.strategy.lock_state().boundary.as_ref().unwrap().index,
        3,
        "按 tail 指纹重定位边界"
    );
    assert_eq!(view.len(), 2, "视图 = [摘要 user, 保留段 m2]");
}

#[tokio::test]
async fn boundary_falls_back_to_full_history_when_fingerprint_missing() {
    // 指纹彻底找不到（边界消息被遗弃）→ 保守丢弃边界回退全史（宁多耗 token
    // 不丢上下文）。
    let h = harness("relocate-miss", config_with(100_000), SpySummarizer::ok());
    h.strategy.restore_state(CompactionState {
        boundary: Some(Boundary {
            summary: "摘要".into(),
            index: 2,
            kind: BoundaryKind::Compacted,
            tail: "已被遗弃的消息指纹".into(),
        }),
        ..CompactionState::default()
    });
    let messages = vec![
        AgentMessage::user_text("m0"),
        AgentMessage::user_text("m1"),
        AgentMessage::user_text("m2"),
    ];
    let view = h.strategy.transform(messages).await;
    assert!(h.strategy.lock_state().boundary.is_none(), "重定位失败丢弃边界");
    assert_eq!(view.len(), 3, "回退全史视图");
}

#[test]
fn from_persisted_relocates_boundary_by_fingerprint() {
    let m1 = AgentMessage::user_text("m1");
    let payload = PersistedCompaction {
        summary: "s".into(),
        boundary: 2,
        boundary_tail: message_boundary_tail(&m1),
        source: Arc::from("auto"),
        compaction_count: 1,
        pre_tokens: 100,
        post_tokens: 10,
        compacted_at: "2026-10-14T00:00:00+00:00".into(),
        messages_summarized: 2,
        reinject: None,
    };
    // 活跃链组成变化（边界前多出 m0b）：位置失效 → 指纹重定位 index=3。
    let shifted = vec![
        AgentMessage::user_text("m0"),
        AgentMessage::user_text("m0b"),
        m1,
        AgentMessage::user_text("m2"),
    ];
    let state = CompactionState::from_persisted(&payload, &shifted).unwrap();
    assert_eq!(state.boundary().unwrap().index, 3);
    // 指纹彻底找不到 → None 保守回退全史。
    let orphan = vec![
        AgentMessage::user_text("x0"),
        AgentMessage::user_text("x1"),
        AgentMessage::user_text("x2"),
    ];
    assert_eq!(CompactionState::from_persisted(&payload, &orphan), None);
}
