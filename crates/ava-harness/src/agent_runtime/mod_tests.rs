//! `agent_runtime` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ava_providers::{ContentBlock, InputContentBlock, InputMessage, Role};

use super::basic_convert_to_llm;
use super::{AgentDeps, AgentInput, AgentRuntime, CompactionInput, ProviderResolver, ResolvedModel};
use crate::compaction::{
    CompactionConfig, CompactionStrategy, StubSummarizer, static_resolver,
};
use crate::message::{AgentMessage, CustomMessage, ToolResultMessage};
use crate::stream::{LlmEventStream, LlmRequestContext, LlmStream, LlmStreamItem};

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
        tools: Arc::new(MockTools),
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
        tools: Arc::new(MockTools),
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
        tools: Arc::new(MockTools),
    })
    .without_inbox();

    let rt = tokio::runtime::Runtime::new().unwrap();
    // 首次 run：显式 history 水合。空 prompt + 无 inbox → 提前收口，但消息已入持有上下文。
    let out = rt.block_on(runtime.run(AgentInput {
        history: vec![AgentMessage::user_text("seed")],
        ..Default::default()
    }));
    assert!(out.is_ok(), "run should not error: {out:?}");

    // 首次 run 后：持有上下文已水合（含 seed + opening 注入的 user 消息）。
    // opening 为空时提前收口，history 停留在 seed。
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
        tools: Arc::new(MockTools),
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
        tools: Arc::new(MockTools),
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

    // 首次 run：显式 history 水合 + 触发工厂构造策略（空 prompt + 无 inbox → 提前收口）。
    let out = rt.block_on(runtime.run(AgentInput {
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
        tools: Arc::new(MockTools),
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
        tools: Arc::new(MockTools),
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
        tools: Arc::new(MockTools),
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


