//! `agent_runtime` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ava_providers::{ContentBlock, InputContentBlock, InputMessage, Role, ToolCall, ToolDefinition};

use super::basic_convert_to_llm;
use super::{
    mount_compaction_context, AgentDeps, AgentInput, AgentRuntime, CompactionInput,
    ConfigOverrides, ProviderResolver, ResolvedModel,
};
use crate::compaction::{
    CompactionConfig, CompactionStrategy, StubSummarizer, static_resolver,
};
use crate::message::{AgentMessage, CustomMessage, ToolResultMessage};
use crate::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};
use crate::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};

/// 最小 mock LLM 流（测试路径不开轮，`stream` 不会真正被消费）。
struct NeverStream;
impl LlmStream for NeverStream {
    fn stream(&self, _ctx: &LlmRequestContext) -> futures_util::future::BoxFuture<'_, LlmEventStream> {
        Box::pin(async move {
            let empty = futures_util::stream::empty::<LlmStreamItem>();
            Box::new(empty) as LlmEventStream
        })
    }
}

/// 最小 mock 模型解析端口。
struct MockResolver;
impl ProviderResolver for MockResolver {
    fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
        Ok(ResolvedModel {
            llm: Arc::new(NeverStream),
            bare_model: "mock".into(),
            vision: false,
            capabilities: None,
        })
    }
}

/// mock 工具面端口（测试不开轮，返回空面即可）。
struct MockTools;
impl super::ToolSource for MockTools {
    fn tools_for<'a>(
        &'a self,
        _def: Option<&'a crate::agents::AgentDefinition>,
        _resolved: &'a ResolvedModel,
    ) -> super::ToolSourceFuture<'a> {
        Box::pin(async move { Ok(Vec::new()) })
    }
}

#[test]
fn basic_convert_filters_custom_and_flattens_tool_result() {
    let convert = basic_convert_to_llm();
    let out = convert(&[
        AgentMessage::user_text("hi"),
        AgentMessage::Custom(CustomMessage {
            kind: "notice".into(),
            payload: serde_json::Value::Null,
        }),
        AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "ReadFile".into(),
            content: vec![
                ContentBlock::Text {
                    text: "line1".into(),
                },
                ContentBlock::Image {
                    image_url: "data:image/png;base64,AA".into(),
                },
            ],
            details: serde_json::Value::Null,
            is_error: false,
            added_tool_names: Vec::new(),
        }),
    ]);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0], InputMessage::user_text("hi"));
    assert_eq!(out[1].role, Role::Tool);
    let result = match &out[1].content[0] {
        InputContentBlock::ToolResult(r) => r,
        other => panic!("expect ToolResult block, got {other:?}"),
    };
    assert_eq!(result.tool_use_id, "c1");
    assert_eq!(result.content, "line1");
    assert_eq!(result.images, vec!["data:image/png;base64,AA".to_string()]);
}

/// `with_compaction` 启用后，`run` 会调用装配工厂（空 prompt + 无投递 → 提前
/// 收口，但压缩装配在开轮判断之前执行，足以验证挂载路径）。
#[test]
fn with_compaction_invokes_factory_on_run() {
    let invoked = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&invoked);
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(MockResolver),
        tools: Some(Arc::new(MockTools)),
    })
    .with_compaction(Box::new(move |input: CompactionInput<'_>| {
        flag.store(true, Ordering::SeqCst);
        let resolved = input.resolved;
        Arc::new(CompactionStrategy::new(
            CompactionConfig {
                model: resolved.bare_model.clone(),
                ..Default::default()
            },
            Arc::new(StubSummarizer),
            input.cancel.clone(),
            Arc::new(|_| {}),
            Arc::new(|_| String::new()),
            0,
            std::path::PathBuf::new(),
            None,
            static_resolver(),
        ))
    }));

    // 默认 inbox + 空 prompt + 无投递 → run 提前收口（不开轮），但压缩装配已执行。
    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(runtime.run(AgentInput::default()));
    assert!(out.is_ok(), "run should not error: {out:?}");
    assert!(invoked.load(Ordering::SeqCst), "compaction factory must be called");
}

/// 未启用压缩时，工厂不会被调用。
#[test]
fn without_compaction_skips_factory() {
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(MockResolver),
        tools: Some(Arc::new(MockTools)),
    });
    // 不启用压缩：字段为 None，无工厂可调。
    assert!(runtime.compaction.is_none());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(runtime.run(AgentInput::default()));
    assert!(out.is_ok(), "run should not error: {out:?}");
}

/// 实例持有上下文：首次 run 水合 history，后续 run（history 为空）复用持有
/// 上下文——消息随 run 追加到实例持有状态，不因 run 收口而丢失。
#[test]
fn context_is_held_across_runs() {
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(MockResolver),
        tools: Some(Arc::new(MockTools)),
    })
    .without_inbox();

    let rt = tokio::runtime::Runtime::new().unwrap();
    // 首次 run：显式 history 水合。空 prompt + 无 inbox → 提前收口，但消息已入持有上下文。
    let out = rt.block_on(runtime.run(AgentInput {
        history: vec![AgentMessage::user_text("seed")],
        ..Default::default()
    }));
    assert!(out.is_ok(), "run should not error: {out:?}");

    // 首次 run 后：持有上下文已水合（含 seed）。无新输入（空 prompt / 空 opening）
    // 时不注入空用户消息、不开轮，history 停留在 seed。
    let held_len = runtime
        .context
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|c| c.messages.len())
        .unwrap_or(0);
    assert!(held_len > 0, "context must be held after first run");

    // 后续 run：history 为空 = 继续持有上下文，不重建。
    let out2 = rt.block_on(runtime.run(AgentInput::default()));
    assert!(out2.is_ok(), "second run should not error: {out2:?}");
    let held_len2 = runtime
        .context
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|c| c.messages.len())
        .unwrap_or(0);
    assert!(held_len2 >= held_len, "context must persist across runs");
}

/// 命令接口：装配压缩并 run 后，`set_auto_compact` / `auto_compact_enabled`
/// 读写策略 enabled（经命令接口，不暴露策略句柄）。
#[test]
fn command_interface_toggles_auto_compact() {
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(MockResolver),
        tools: Some(Arc::new(MockTools)),
    })
    .with_compaction(Box::new(|input: CompactionInput<'_>| {
        let resolved = input.resolved;
        Arc::new(CompactionStrategy::new(
            CompactionConfig {
                model: resolved.bare_model.clone(),
                ..Default::default()
            },
            Arc::new(StubSummarizer),
            input.cancel.clone(),
            Arc::new(|_| {}),
            Arc::new(|_| String::new()),
            0,
            std::path::PathBuf::new(),
            None,
            static_resolver(),
        ))
    }));

    // 未 run 前策略未构造 → 命令接口返回 None。
    assert_eq!(runtime.auto_compact_enabled(), None);

    // run 触发工厂构造策略（空 prompt 提前收口，但装配已执行）。
    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(runtime.run(AgentInput::default()));
    assert!(out.is_ok(), "run should not error: {out:?}");

    // 策略已构造：默认 enabled = true。
    assert_eq!(runtime.auto_compact_enabled(), Some(true));

    // set_auto_compact 关闭 → 命令接口读回 false。
    runtime.set_auto_compact(false);
    assert_eq!(runtime.auto_compact_enabled(), Some(false));

    // 重新打开。
    runtime.set_auto_compact(true);
    assert_eq!(runtime.auto_compact_enabled(), Some(true));
}

/// 命令接口：`context_usage`（未装配/未构造返回 None）+ `compact_context`
/// （对实例持有上下文执行手动压缩，返回摘要）。
#[test]
fn command_interface_compacts_held_context() {
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(MockResolver),
        tools: Some(Arc::new(MockTools)),
    })
    .without_inbox()
    .with_compaction(Box::new(|input: CompactionInput<'_>| {
        let resolved = input.resolved;
        Arc::new(CompactionStrategy::new(
            CompactionConfig {
                model: resolved.bare_model.clone(),
                ..Default::default()
            },
            Arc::new(StubSummarizer),
            input.cancel.clone(),
            Arc::new(|_| {}),
            Arc::new(|_| String::new()),
            0,
            std::path::PathBuf::new(),
            None,
            static_resolver(),
        ))
    }));

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 未 run 前：策略未构造，context_usage 返回 None。
    assert_eq!(runtime.context_usage(), None);

    // 首次 run：显式 history 水合 + 触发工厂构造策略并跑完一轮（无新输入不开轮，
    // 故须给一条实际提问，用量才会被策略记账）。
    let out = rt.block_on(runtime.run(AgentInput {
        prompt: "继续".into(),
        history: vec![AgentMessage::user_text("seed work")],
        ..Default::default()
    }));
    assert!(out.is_ok(), "run should not error: {out:?}");

    // 策略已构造：context_usage 有读数（measure 基于持有上下文/账本）。
    assert!(runtime.context_usage().is_some(), "usage should be measurable after run");

    // 手动压缩持有上下文（含 seed + opening 注入的 user 消息，非空 → 返回摘要）。
    let summary = rt.block_on(runtime.compact_context());
    assert!(summary.is_some(), "compact_context should summarize non-empty context");
    let text = summary.unwrap();
    assert!(text.contains("compacted"), "stub summary should mention compaction: {text}");
}

/// 溢出自愈 mock：首段流返回 prompt_too_long 错误收尾（带真值窗口 200000），
/// 续跑流返回正常 EndTurn 文本。
struct OverflowStream(std::sync::atomic::AtomicUsize);
impl LlmStream for OverflowStream {
    fn stream(&self, _ctx: &LlmRequestContext) -> futures_util::future::BoxFuture<'_, LlmEventStream> {
        let call = self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let msg = if call == 0 {
                crate::message::AssistantMessage {
                    content: vec![ContentBlock::Text {
                        text: "prompt is too long: 210000 tokens > 200000 maximum".into(),
                    }],
                    stop_reason: crate::message::StopReason::Error,
                    error_message: Some("prompt is too long: 210000 tokens > 200000 maximum".into()),
                    usage: ava_providers::Usage::default(),
                    model: "mock".into(),
                }
            } else {
                crate::message::AssistantMessage::text("mock", "recovered")
            };
            let stream = futures_util::stream::iter(vec![LlmStreamItem::Done(msg)]);
            Box::new(stream) as LlmEventStream
        })
    }
}

/// 溢出模型解析端口（注入 OverflowStream）。
struct OverflowResolver(Arc<OverflowStream>);
impl ProviderResolver for OverflowResolver {
    fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
        Ok(ResolvedModel {
            llm: Arc::clone(&self.0) as Arc<dyn LlmStream>,
            bare_model: "mock".into(),
            vision: false,
            capabilities: None,
        })
    }
}

/// 溢出自愈：错误收尾命中 prompt_too_long → 运行时窗口覆盖 + 强制压缩 + 续跑
/// 重试成功（`overflow_recovered = true`，输出为续跑文本）。
#[test]
fn overflow_self_heal_compacts_and_continues() {
    let llm = Arc::new(OverflowStream(std::sync::atomic::AtomicUsize::new(0)));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(OverflowResolver(Arc::clone(&llm))),
        tools: Some(Arc::new(MockTools)),
    })
    .without_inbox()
    .with_compaction(Box::new(|input: CompactionInput<'_>| {
        let resolved = input.resolved;
        Arc::new(CompactionStrategy::new(
            CompactionConfig { model: resolved.bare_model.clone(), ..Default::default() },
            Arc::new(StubSummarizer),
            input.cancel.clone(),
            Arc::new(|_| {}),
            Arc::new(|_| String::new()),
            0,
            std::path::PathBuf::new(),
            None,
            static_resolver(),
        ))
    }))
    .with_overflow_retries(1);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt
        .block_on(runtime.run(AgentInput { prompt: "go".into(), ..Default::default() }))
        .expect("run must succeed after self-heal");

    assert_eq!(llm.0.load(Ordering::SeqCst), 2, "must retry once after overflow");
    assert!(out.overflow_recovered, "overflow_recovered must be flagged");
    assert_ne!(out.reason, crate::event::TurnReason::Error);
    assert_eq!(out.output, "recovered");
}

/// 未启用压缩时溢出不自愈：错误收尾原样返回（`overflow_recovered = false`）。
#[test]
fn overflow_without_compaction_returns_error() {
    let llm = Arc::new(OverflowStream(std::sync::atomic::AtomicUsize::new(0)));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(OverflowResolver(Arc::clone(&llm))),
        tools: Some(Arc::new(MockTools)),
    })
    .without_inbox();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt
        .block_on(runtime.run(AgentInput { prompt: "go".into(), ..Default::default() }))
        .expect("run itself must not error");

    assert_eq!(llm.0.load(Ordering::SeqCst), 1, "no retry without compaction");
    assert!(!out.overflow_recovered);
    assert_eq!(out.reason, crate::event::TurnReason::Error);
}

/// 常驻驱动 mock：每次调用返回一条普通 assistant 文本（可观察续跑次数）。
struct EchoStream(Arc<std::sync::atomic::AtomicUsize>);
impl LlmStream for EchoStream {
    fn stream(&self, _ctx: &LlmRequestContext) -> futures_util::future::BoxFuture<'_, LlmEventStream> {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let msg = crate::message::AssistantMessage::text("mock", format!("reply{n}"));
            let stream = futures_util::stream::iter(vec![LlmStreamItem::Done(msg)]);
            Box::new(stream) as LlmEventStream
        })
    }
}

/// 常驻驱动解析端口（注入 EchoStream）。
struct EchoResolver(Arc<EchoStream>);
impl ProviderResolver for EchoResolver {
    fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
        Ok(ResolvedModel {
            llm: self.0.clone() as Arc<dyn LlmStream>,
            bare_model: "mock".into(),
            vision: false,
            capabilities: None,
        })
    }
}

/// 常驻驱动：`drive` 启动后 inbox 空时挂起不散场；`followup` 投递唤醒自动续轮
/// （LLM 调用次数递增）；`cancel` 后收口返回。对齐 dsh `ReactLoopAgent`——
/// inbox 控制续轮/续步，内核处理 + 钩子。
#[test]
fn drive_resident_continues_on_followup_and_exits_on_cancel() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = Arc::new(AgentRuntime::new(AgentDeps {
        provider: Arc::new(EchoResolver(Arc::new(EchoStream(Arc::clone(&calls))))),
        tools: Some(Arc::new(MockTools)),
    }));
    let cancel = tokio_util::sync::CancellationToken::new();
    let runtime2 = Arc::clone(&runtime);
    let cancel2 = cancel.clone();

    // drive 常驻：首个 prompt 触发首轮，其后 inbox 空挂起。
    let handle = rt.spawn(async move {
        runtime2
            .drive(AgentInput { prompt: "start".into(), cancel: cancel2, ..Default::default() })
            .await
    });

    // 等首轮完成（至少一次 LLM 调用）。
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(calls.load(Ordering::SeqCst) >= 1, "first turn must run");

    // 投递 next-turn：唤醒 drive 自动续轮（LLM 调用次数递增）。
    runtime.followup(AgentMessage::user_text("again")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(150));
    let after = calls.load(Ordering::SeqCst);
    assert!(after >= 2, "followup must auto-continue a new turn, calls={after}");

    // 再投递一次，确认续轮持续。
    runtime.followup(AgentMessage::user_text("third")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(
        calls.load(Ordering::SeqCst) >= 3,
        "second followup must continue again"
    );

    // cancel 后收口返回。
    cancel.cancel();
    rt.block_on(async {
        handle.await.expect("drive task must join").expect("drive must return Ok");
    });
}

/// 请求视图快照（记录 mock 流看到的请求，供 C1/C2/C3 断言）。
#[derive(Debug, Default, Clone)]
struct RequestSnapshot {
    user_texts: Vec<String>,
    tool_names: Vec<String>,
    max_tokens: u32,
    temperature: Option<f32>,
}

/// 记录请求视图并返回单条 assistant 文本的 mock 流。
struct RecordingStream(Arc<std::sync::Mutex<Vec<RequestSnapshot>>>);

impl LlmStream for RecordingStream {
    fn stream(&self, ctx: &LlmRequestContext) -> futures_util::future::BoxFuture<'_, LlmEventStream> {
        let mut user_texts = Vec::new();
        for message in &ctx.messages {
            for block in &message.content {
                if let InputContentBlock::Text { text } = block {
                    user_texts.push(text.clone());
                }
            }
        }
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(RequestSnapshot {
                user_texts,
                tool_names: ctx.tools.iter().map(|t| t.name.clone()).collect(),
                max_tokens: ctx.max_tokens,
                temperature: ctx.temperature,
            });
        let msg = crate::message::AssistantMessage::text("mock", "ok");
        Box::pin(async move {
            let stream = futures_util::stream::iter(vec![LlmStreamItem::Done(msg)]);
            Box::new(stream) as LlmEventStream
        })
    }
}

/// 记录型解析端口（注入 [`RecordingStream`]）。
struct RecordingResolver(Arc<RecordingStream>);

impl ProviderResolver for RecordingResolver {
    fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
        Ok(ResolvedModel {
            llm: Arc::clone(&self.0) as Arc<dyn LlmStream>,
            bare_model: "mock".into(),
            vision: false,
            capabilities: None,
        })
    }
}

/// 计数工具面端口（C2：直传工具面时不得被调用）。
struct CountingTools(Arc<std::sync::atomic::AtomicUsize>);

impl super::ToolSource for CountingTools {
    fn tools_for<'a>(
        &'a self,
        _def: Option<&'a crate::agents::AgentDefinition>,
        _resolved: &'a ResolvedModel,
    ) -> super::ToolSourceFuture<'a> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(Vec::new()) })
    }
}

/// 最小直传工具（C2 测试用；不应被执行）。
struct StubTool(&'static str);

impl AgentTool for StubTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0.into(),
            description: Some("stub".into()),
            input_schema: serde_json::json!({ "type": "object", "properties": {} }),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &tokio_util::sync::CancellationToken,
        _update: ToolProgressFn,
    ) -> futures_util::future::BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        Box::pin(async { Err(ToolFailure::message("stub tool must not execute")) })
    }
}

/// C1：`opening` 非空时替代 `prompt` 分支（宿主预构造首轮消息，按序进入请求）。
#[test]
fn opening_replaces_prompt_branch() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(RecordingResolver(Arc::new(RecordingStream(Arc::clone(&seen))))),
        tools: None,
    })
    .without_inbox();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(runtime.run(AgentInput {
        prompt: "ignored".into(),
        opening: vec![AgentMessage::user_text("meta"), AgentMessage::user_text("real input")],
        tools: Some(Vec::new()),
        ..Default::default()
    }));
    assert!(out.is_ok(), "run should not error: {out:?}");

    let snapshots = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(snapshots.len(), 1, "one request expected");
    assert_eq!(
        snapshots[0].user_texts,
        vec!["meta".to_string(), "real input".to_string()],
        "opening must replace prompt branch, not be appended to it"
    );
}

/// C2：`AgentInput.tools` 直传时不调用 `ToolSource`，直传工具面进入请求；
/// 二者皆缺时为装配错误。
#[test]
fn direct_tools_bypass_tool_source() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let source_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(RecordingResolver(Arc::new(RecordingStream(Arc::clone(&seen))))),
        tools: Some(Arc::new(CountingTools(Arc::clone(&source_calls)))),
    })
    .without_inbox();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(runtime.run(AgentInput {
        prompt: "go".into(),
        tools: Some(vec![Arc::new(StubTool("SessionTool")) as Arc<dyn AgentTool>]),
        ..Default::default()
    }));
    assert!(out.is_ok(), "run should not error: {out:?}");
    assert_eq!(source_calls.load(Ordering::SeqCst), 0, "ToolSource must not be called");
    let snapshots = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(
        snapshots[0].tool_names,
        vec!["SessionTool".to_string()],
        "direct tools must reach the request view"
    );

    // 二者皆缺：装配错误（而非静默空工具面）。
    let bare = AgentRuntime::new(AgentDeps {
        provider: Arc::new(RecordingResolver(Arc::new(RecordingStream(Arc::new(
            std::sync::Mutex::new(Vec::new()),
        ))))),
        tools: None,
    })
    .without_inbox();
    let err = rt
        .block_on(bare.run(AgentInput { prompt: "go".into(), ..Default::default() }))
        .expect_err("missing tool surface must fail loudly");
    assert!(matches!(err, super::AgentRunError::Tools(_)), "unexpected error: {err:?}");
}

/// C3：`config_overrides` 逐项覆盖门面定型值（覆盖经由压缩工厂读到的定型
/// `LoopConfig`，并体现在请求视图上）。
#[test]
fn config_overrides_apply_to_loop_config() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(RecordingResolver(Arc::new(RecordingStream(Arc::clone(&seen))))),
        tools: None,
    })
    .without_inbox()
    .with_compaction(Box::new(|input: CompactionInput<'_>| {
        let config = input.config;
        // 定型 config 应已应用覆盖（压缩策略按此派生阈值）。
        assert_eq!(config.max_tokens, 4096, "override must beat model/None default");
        assert_eq!(config.temperature, Some(0.3));
        Arc::new(CompactionStrategy::new(
            CompactionConfig {
                model: input.resolved.bare_model.clone(),
                ..Default::default()
            },
            Arc::new(StubSummarizer),
            input.cancel.clone(),
            Arc::new(|_| {}),
            Arc::new(|_| String::new()),
            0,
            std::path::PathBuf::new(),
            None,
            static_resolver(),
        ))
    }));

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt.block_on(runtime.run(AgentInput {
        prompt: "go".into(),
        tools: Some(Vec::new()),
        config_overrides: Some(ConfigOverrides {
            max_tokens: Some(4096),
            temperature: Some(0.3),
            ..Default::default()
        }),
        ..Default::default()
    }));
    assert!(out.is_ok(), "run should not error: {out:?}");

    let snapshots = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(snapshots[0].max_tokens, 4096, "override must reach the request");
    assert_eq!(snapshots[0].temperature, Some(0.3));
}

/// 续跑模式（`resume`）：不注入任何新输入，以 `history` 末条非 assistant 消息
/// 直接续跑一轮；历史为空 / 末条为 assistant 由内核违约报错。
#[test]
fn resume_continues_history_without_new_input() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(RecordingResolver(Arc::new(RecordingStream(Arc::clone(&seen))))),
        tools: None,
    })
    .without_inbox();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt
        .block_on(runtime.run(AgentInput {
            prompt: "ignored prompt".into(),
            opening: vec![AgentMessage::user_text("ignored opening")],
            resume: true,
            history: vec![AgentMessage::user_text("earlier")],
            tools: Some(Vec::new()),
            ..Default::default()
        }))
        .expect("resume run must succeed");
    assert_eq!(out.reason, crate::event::TurnReason::Completed);

    let snapshots = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(
        snapshots[0].user_texts,
        vec!["earlier".to_string()],
        "resume must not inject prompt/opening"
    );

    // 历史为空：内核违约（无可续跑内容）。
    let fresh = AgentRuntime::new(AgentDeps {
        provider: Arc::new(RecordingResolver(Arc::new(RecordingStream(Arc::new(
            std::sync::Mutex::new(Vec::new()),
        ))))),
        tools: None,
    })
    .without_inbox();
    let empty = rt.block_on(fresh.run(AgentInput {
        resume: true,
        tools: Some(Vec::new()),
        ..Default::default()
    }));
    assert!(empty.is_err(), "resume without history must fail loudly");
}



#[test]
fn mount_compaction_context_composes_with_host_hook_instead_of_overwriting() {
    let mut config = crate::LoopConfig::new("mock", basic_convert_to_llm());
    config.hooks.transform_context = Some(Arc::new(|mut messages: Vec<AgentMessage>| {
        Box::pin(async move {
            messages.push(AgentMessage::user_text("host-injected"));
            messages
        })
    }));
    let policy: crate::hooks::TransformContext = Arc::new(|mut messages: Vec<AgentMessage>| {
        Box::pin(async move {
            messages.push(AgentMessage::user_text("compacted"));
            messages
        })
    });
    mount_compaction_context(&mut config, policy);
    let transform = config
        .hooks
        .transform_context
        .take()
        .expect("transform_context mounted");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let out = runtime.block_on(transform(Vec::new()));
    assert_eq!(
        out,
        vec![
            AgentMessage::user_text("compacted"),
            AgentMessage::user_text("host-injected")
        ],
        "压缩策略在内层、宿主注入在外层，宿主钩子不得被覆盖"
    );
}
