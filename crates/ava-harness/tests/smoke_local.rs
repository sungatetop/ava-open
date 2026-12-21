//! M4 冒烟：local 供应商真实 API（不经 mock，按「真实 API 调用」约定执行）。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-harness --test smoke_local -- --ignored --nocapture`
//!
//! 验证点：文本轮（流式 delta + 落定）、工具轮（模型真实发起工具调用，
//! 结果回填后续轮）。

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use ava_harness::agent_runtime::{
    AgentDeps, AgentInput, AgentRuntime, CompactionInput, ProviderResolver, ResolvedModel, ToolSource,
    ToolSourceFuture,
};
use ava_harness::agents::AgentDefinition;
use ava_harness::compaction::{CompactionConfig, CompactionStrategy, ProviderSummarizer, static_resolver};
use ava_harness::{
    AgentContext, AgentMessage, AgentTool, AgentToolResult, LoopConfig, LoopHooks, ProviderLlmStream, ToolFailure,
    run_agent_loop,
};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::{Provider, ToolCall, ToolDefinition};
use common::{collector, full_convert, pass_through};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

fn local_stream() -> Arc<dyn ava_harness::LlmStream> {
    let provider: Arc<dyn Provider> =
        Arc::new(OpenAiClient::new(OpenAiConfig::new(BASE_URL, Some(API_KEY.into()))));
    Arc::new(ProviderLlmStream::new(provider))
}

/// 查询天气的测试工具。
struct WeatherTool {
    executed: Arc<Mutex<Vec<String>>>,
}

impl AgentTool for WeatherTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "get_weather".into(),
            description: Some("查询指定城市的当前天气".into()),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "city": { "type": "string" } },
                "required": ["city"]
            }),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ava_harness::ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let city = call
            .arguments
            .get("city")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let executed = self.executed.clone();
        Box::pin(async move {
            executed.lock().unwrap().push(city.clone());
            Ok(AgentToolResult::text(format!("{city}：晴，25°C")))
        })
    }
}

/// 截图测试工具：返回文本 + 纯红色 64x64 PNG（data URL，进多模态输入）。
struct ScreenshotTool {
    executed: Arc<Mutex<Vec<String>>>,
}

impl AgentTool for ScreenshotTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "take_screenshot".into(),
            description: Some("截取当前屏幕并返回截图".into()),
            input_schema: serde_json::json!({ "type": "object", "properties": {} }),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ava_harness::ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let executed = self.executed.clone();
        Box::pin(async move {
            executed.lock().unwrap().push("take_screenshot".into());
            // 64x64 纯红色 PNG（测试夹具，固定 base64）。
            let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAYAAACqaXHeAAAAAXNSR0IArs4c6QAAAARnQU1BAACxjwv8YQUAAAAJcEhZcwAADsMAAA7DAcdvqGQAAACMSURBVHhe7dAhAQAADITA7196K0ADEGeQ7LYzawBFkwZQNGkARZMGUDRpAEWTBlA0aQBFkwZQNGkARZMGUDRpAEWTBlA0aQBFkwZQNGkARZMGUDRpAEWTBlA0aQBFkwZQNGkARZMGUDRpAEWTBlA0aQBFkwZQNGkARZMGUDRpAEWTBlA0aQBFE/mA3QNDiOHS/086WQAAAABJRU5ErkJggg==";
            Ok(AgentToolResult::text_with_images("已截取当前屏幕", vec![png.into()]))
        })
    }
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn local_provider_text_turn() {
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.system_prompt = Some("你是一个简洁的助手，回答不超过两句话。".into());
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("用一句话介绍你自己")],
        &mut context,
        &config,
        &cancel,
        local_stream(),
        emit,
    )
    .await
    .unwrap().messages;

    // 落定：prompt + 一条 assistant 回复（new_messages 含 prompts），含非空文本。
    assert_eq!(new_messages.len(), 2);
    assert!(matches!(&new_messages[0], ava_harness::AgentMessage::User(_)));
    let ava_harness::AgentMessage::Assistant(message) = &new_messages[1] else {
        panic!("expected assistant message");
    };
    let text = message
        .content
        .iter()
        .filter_map(|b| match b {
            ava_providers::ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("");
    assert!(!text.trim().is_empty(), "assistant text should not be empty");

    // 流式：MessageUpdate 增量确已发射。
    assert!(
        events.lock().unwrap().iter().any(|e| matches!(e, ava_harness::AgentEvent::MessageUpdate { .. })),
        "expected streaming MessageUpdate events"
    );
    println!("assistant: {text}");
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn local_provider_tool_turn() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(WeatherTool { executed: executed.clone() }));
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("调用 get_weather 查询北京的天气，并告诉我结果")],
        &mut context,
        &config,
        &cancel,
        local_stream(),
        emit,
    )
    .await
    .unwrap().messages;

    // 工具确被执行。
    let executed = executed.lock().unwrap().clone();
    assert!(!executed.is_empty(), "tool should have been executed");
    println!("tool executed with cities: {executed:?}");

    // 工具结果进入 new_messages，且其后还有总结轮 assistant 消息。
    let tool_result_index = new_messages
        .iter()
        .position(|m| matches!(m, ava_harness::AgentMessage::ToolResult(_)))
        .expect("tool result should be appended");
    assert!(new_messages[tool_result_index + 1..]
        .iter()
        .any(|m| matches!(m, ava_harness::AgentMessage::Assistant(_))),
        "assistant should continue after tool result");

    // 工具执行事件已发射。
    assert!(
        events.lock().unwrap().iter().any(|e| matches!(e, ava_harness::AgentEvent::ToolExecutionStart { .. })),
        "expected ToolExecutionStart events"
    );
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn local_provider_vision_turn() {
    // 视觉冒烟：截图工具返回纯红色 PNG（data URL，经 Image 块 → 压平进
    // ToolResultContentBlock.images），验证模型能描述图片内容。
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(ScreenshotTool { executed: executed.clone() }));
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();

    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("调用 take_screenshot 截屏，然后描述截图是什么颜色")],
        &mut context,
        &config,
        &cancel,
        local_stream(),
        emit,
    )
    .await
    .unwrap().messages;

    // 工具确被执行，其后有总结轮。
    assert!(!executed.lock().unwrap().is_empty(), "screenshot tool should have been executed");
    let final_text = new_messages
        .iter()
        .rev()
        .filter_map(|m| match m {
            ava_harness::AgentMessage::Assistant(a) => Some(
                a.content
                    .iter()
                    .filter_map(|b| match b {
                        ava_providers::ContentBlock::Text { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(""),
            ),
            _ => None,
        })
        .find(|t| !t.trim().is_empty())
        .expect("assistant should describe the screenshot");
    println!("assistant: {final_text}");

    // 模型应识别出截图为红色（夹具是纯红 PNG）。
    let lower = final_text.to_lowercase();
    assert!(
        lower.contains("红") || lower.contains("red"),
        "assistant should describe the screenshot as red, got: {final_text}"
    );
}

/// 真实 local 供应商解析器（每次 run 生成独立流；压缩摘要走独立请求）。
struct LocalResolver(Arc<dyn Provider>);

impl ProviderResolver for LocalResolver {
    fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
        Ok(ResolvedModel {
            llm: Arc::new(ProviderLlmStream::new(Arc::clone(&self.0))),
            bare_model: MODEL.into(),
            vision: false,
            capabilities: None,
        })
    }
}

/// 无工具面（文本轮足够）。
struct NoTools;

impl ToolSource for NoTools {
    fn tools_for<'a>(
        &'a self,
        _def: Option<&'a AgentDefinition>,
        _resolved: &'a ResolvedModel,
    ) -> ToolSourceFuture<'a> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }
}

/// AgentRuntime 门面冒烟：实例持有上下文跨 run + 压缩命令接口（真实 API）。
///
/// 验证点：
/// 1. 首次 run 后实例持有上下文（`context_usage` 可读）；
/// 2. 后续 run 不传 history，模型凭实例持有的上下文答出此前告知的事实；
/// 3. 命令接口开关读写（`auto_compact_enabled` / `set_auto_compact`）；
/// 4. `compact_context` 经 `ProviderSummarizer` 真实压缩返回非空摘要；
/// 5. 压缩后继续会话：边界全量折叠，模型经摘要仍记得事实。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn agent_runtime_facade_context_and_compaction() {
    let provider: Arc<dyn Provider> =
        Arc::new(OpenAiClient::new(OpenAiConfig::new(BASE_URL, Some(API_KEY.into()))));
    let summarizer_provider = Arc::clone(&provider);

    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(LocalResolver(Arc::clone(&provider))),
        tools: Some(Arc::new(NoTools)),
    })
    .with_compaction(Box::new(move |input: CompactionInput<'_>| {
        Arc::new(CompactionStrategy::new(
            CompactionConfig {
                model: input.resolved.bare_model.clone(),
                ..Default::default()
            },
            Arc::new(ProviderSummarizer::new(
                Arc::clone(&summarizer_provider),
                input.resolved.bare_model.clone(),
            )),
            input.cancel.clone(),
            Arc::new(|_| {}),
            Arc::new(|_| String::new()),
            0,
            std::path::PathBuf::new(),
            None,
            static_resolver(),
        ))
    }));

    // 统一输入构造：history 恒空 —— 跨 run 记忆只能来自实例持有的上下文。
    let input = |prompt: &str| AgentInput {
        prompt: prompt.into(),
        opening: Vec::new(),
        resume: false,
        tools: None,
        config_overrides: None,
        history: Vec::new(),
        system_prompt: Some("你是简洁的助手，回答不超过两句话。".into()),
        model: None,
        max_tokens: None,
        max_turns: None,
        structured_output: false,
        hooks: LoopHooks::new(pass_through()),
        cancel: CancellationToken::new(),
        sinks: Vec::new(),
        progress: None,
        resolved: None,
    };
    let recall_prompt = "我刚才告诉你的最喜欢的数字是多少？只回答数字。";

    // Run 1：告知事实。run 后实例持有上下文，压缩策略已构造，用量可读。
    let out1 = runtime
        .run(input("我的名字叫小明，最喜欢的数字是 42。请用一句话确认。"))
        .await
        .unwrap();
    println!("run1: {}", out1.output);
    assert!(!out1.output.trim().is_empty(), "run1 should reply");
    assert!(
        runtime.context_usage().is_some(),
        "usage should be measurable after first run"
    );

    // 命令接口：开关读写。
    assert_eq!(runtime.auto_compact_enabled(), Some(true));
    runtime.set_auto_compact(false);
    assert_eq!(runtime.auto_compact_enabled(), Some(false));
    runtime.set_auto_compact(true);
    assert_eq!(runtime.auto_compact_enabled(), Some(true));

    // Run 2：不传 history —— 模型凭实例持有的上下文答出 42。
    let out2 = runtime.run(input(recall_prompt)).await.unwrap();
    println!("run2: {}", out2.output);
    assert!(
        out2.output.contains("42") || out2.output.contains("四十二"),
        "held context must persist across runs, got: {}",
        out2.output
    );

    // 手动压缩：ProviderSummarizer 真实调用，返回非空摘要（边界全量折叠）。
    let summary = runtime
        .compact_context()
        .await
        .expect("manual compaction should summarize non-empty context");
    println!("compact summary: {summary}");
    assert!(!summary.trim().is_empty(), "summary should not be empty");

    // Run 3：压缩后继续会话 —— 模型经摘要仍记得 42（压缩边界跨 run 生效）。
    let out3 = runtime.run(input(recall_prompt)).await.unwrap();
    println!("run3: {}", out3.output);
    assert!(
        out3.output.contains("42") || out3.output.contains("四十二"),
        "compacted context must retain facts via summary, got: {}",
        out3.output
    );
}
