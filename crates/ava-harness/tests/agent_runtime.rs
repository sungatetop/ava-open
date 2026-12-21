//! agent_runtime 门面集成测试：定义 + 用户输入 → 执行结果（mock LLM，全离线）。

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use common::{collector, label, text_turn, MockStream, MODEL};
use tokio_util::sync::CancellationToken;

use ava_harness::agents::AgentDefinition;
use ava_harness::agent_runtime::{
    sink_chain, snapshot, AgentDeps, AgentInput, AgentRuntime, ProgressHook, ProviderResolver,
    ResolvedModel, ToolSource, ToolSourceFuture,
};
use ava_harness::{AgentEvent, AgentMessage, LoopHooks, TurnReason};

/// 固定返回 mock 流的解析器（无 caps，max_tokens 走 LoopConfig 默认）。
struct FixedResolver(Arc<MockStream>);

impl ProviderResolver for FixedResolver {
    fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
        let llm: Arc<dyn ava_harness::LlmStream> = self.0.clone();
        Ok(ResolvedModel {
            llm,
            bare_model: MODEL.into(),
            vision: false,
            capabilities: None,
        })
    }
}

/// 无工具面（文本轮足够）；记录分派到的定义以验证门控传递。
struct NoTools(Arc<Mutex<Vec<Option<String>>>>);

impl ToolSource for NoTools {
    fn tools_for<'a>(
        &'a self,
        def: Option<&'a AgentDefinition>,
        _resolved: &'a ResolvedModel,
    ) -> ToolSourceFuture<'a> {
        self.0.lock().unwrap().push(def.map(|d| d.agent_type.clone()));
        Box::pin(std::future::ready(Ok(Vec::new())))
    }
}

#[tokio::test]
async fn run_returns_aggregated_output() {
    let stream = MockStream::scripted(vec![text_turn("hello")]);
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(FixedResolver(Arc::clone(&stream))),
        tools: Some(Arc::new(NoTools(Arc::new(Mutex::new(Vec::new()))))),
    });
    let out = runtime
        .run(AgentInput {
            prompt: "hi".into(),
            opening: Vec::new(),
            resume: false,
            tools: None,
            config_overrides: None,
            history: Vec::new(),
            system_prompt: Some("sys".into()),
            model: None,
            max_tokens: None,
            max_turns: None,
            structured_output: false,
            hooks: LoopHooks::new(common::pass_through()),
            cancel: CancellationToken::new(),
            sinks: Vec::new(),
            progress: None,
            resolved: None,
        })
        .await
        .expect("run ok");

    assert_eq!(out.output, "hello");
    assert_eq!(out.structured, None);
    assert_eq!(out.reason, TurnReason::Completed);
    assert_eq!(out.messages.len(), 2);
    assert_eq!(out.tool_count, 0);
    assert_eq!((out.input_tokens, out.output_tokens), (0, 0));
    // 消息与上下文同构：prompt + assistant。
    assert_eq!(out.messages[0], AgentMessage::user_text("hi"));
    // 请求进入 mock 流一次。
    assert_eq!(stream.request_count(), 1);
}

#[tokio::test]
async fn definition_flows_to_tool_source_and_prompt_falls_back() {
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let seen_defs = Arc::new(Mutex::new(Vec::new()));
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(FixedResolver(Arc::clone(&stream))),
        tools: Some(Arc::new(NoTools(Arc::clone(&seen_defs)))),
    })
    .with_definition(
        AgentDefinition::new("code-reviewer", "reviews code", "review prompt"),
    );

    // system_prompt 未覆盖 → 回退 definition.system_prompt。
    let out = runtime
        .run(AgentInput {
            prompt: "task".into(),
            opening: Vec::new(),
            resume: false,
            tools: None,
            config_overrides: None,
            history: Vec::new(),
            system_prompt: None,
            model: None,
            max_tokens: None,
            max_turns: Some(2),
            structured_output: false,
            hooks: LoopHooks::new(common::pass_through()),
            cancel: CancellationToken::new(),
            sinks: Vec::new(),
            progress: None,
            resolved: None,
        })
        .await
        .expect("run ok");
    let req = stream.last_request().expect("request recorded");
    assert_eq!(req.system_prompt.as_deref(), Some("review prompt"));
    assert_eq!(out.reason, TurnReason::Completed);
    // 定义完整传至工具面端口（门控来源）。
    assert_eq!(*seen_defs.lock().unwrap(), vec![Some("code-reviewer".into())]);
}

#[tokio::test]
async fn extra_sink_and_progress_receive_run_events() {
    let stream = MockStream::scripted(vec![text_turn("final report")]);
    let (extra, events) = collector();
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = Arc::clone(&seen);
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(FixedResolver(stream)),
        tools: Some(Arc::new(NoTools(Arc::new(Mutex::new(Vec::new()))))),
    });
    let out = runtime
        .run(AgentInput {
            prompt: "hi".into(),
            opening: Vec::new(),
            resume: false,
            tools: None,
            config_overrides: None,
            history: Vec::new(),
            system_prompt: None,
            model: None,
            max_tokens: None,
            max_turns: None,
            structured_output: false,
            hooks: LoopHooks::new(common::pass_through()),
            cancel: CancellationToken::new(),
            sinks: vec![extra],
            progress: Some(ProgressHook {
                agent_id: "agent-1".into(),
                agent_type: "explore".into(),
                callback: Arc::new(move |p| seen_cb.lock().unwrap().push(p.thought)),
            }),
            resolved: None,
        })
        .await
        .expect("run ok");

    // 额外汇收到完整事件序列（末事件为 agent_end）。
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
    // 进度回调在 run 收口强制送达（thought = 全程叙述累积）；节流语义与
    // 原宿主实现一致（agent_start 首发空叙述，step/turn 边界与收口强制达）。
    assert_eq!(out.output, "final report");
    let thoughts = seen.lock().unwrap();
    assert_eq!(thoughts.first().map(String::as_str), Some(""));
    assert_eq!(thoughts.last().map(String::as_str), Some("final report"));
}

#[tokio::test]
async fn resolve_failure_maps_to_run_error() {
    struct Failing;
    impl ProviderResolver for Failing {
        fn resolve(&self, _model: Option<&str>) -> Result<ResolvedModel, String> {
            Err("no provider".into())
        }
    }
    let runtime = AgentRuntime::new(AgentDeps {
        provider: Arc::new(Failing),
        tools: Some(Arc::new(NoTools(Arc::new(Mutex::new(Vec::new()))))),
    });
    let err = runtime
        .run(AgentInput {
            prompt: "hi".into(),
            opening: Vec::new(),
            resume: false,
            tools: None,
            config_overrides: None,
            history: Vec::new(),
            system_prompt: None,
            model: None,
            max_tokens: None,
            max_turns: None,
            structured_output: false,
            hooks: LoopHooks::new(common::pass_through()),
            cancel: CancellationToken::new(),
            sinks: Vec::new(),
            progress: None,
            resolved: None,
        })
        .await
        .expect_err("resolve fails");
    assert!(err.to_string().contains("no provider"), "{err}");
}

/// 构造最小 AgentInput（prompt 可空，用于空闲唤醒开轮场景）。
fn input_with_prompt(prompt: &str) -> AgentInput {
    AgentInput {
        prompt: prompt.into(),
        opening: Vec::new(),
        resume: false,
        tools: None,
        config_overrides: None,
        history: Vec::new(),
        system_prompt: None,
        model: None,
        max_tokens: None,
        max_turns: None,
        structured_output: false,
        hooks: LoopHooks::new(common::pass_through()),
        cancel: CancellationToken::new(),
        sinks: Vec::new(),
        progress: None,
        resolved: None,
    }
}

#[tokio::test]
async fn followup_wakes_idle_driver_and_opens_turn() {
    let stream = MockStream::scripted(vec![text_turn("followed up")]);
    let runtime = Arc::new(AgentRuntime::new(AgentDeps {
        provider: Arc::new(FixedResolver(Arc::clone(&stream))),
        tools: Some(Arc::new(NoTools(Arc::new(Mutex::new(Vec::new()))))),
    }));
    // 空闲时投递 next-turn + 唤醒。
    runtime.followup(AgentMessage::user_text("queued")).expect("followup ok");
    let out = runtime.run(input_with_prompt("")).await.expect("run ok");
    assert_eq!(out.output, "followed up");
    assert_eq!(out.messages[0], AgentMessage::user_text("queued"));
    assert_eq!(stream.request_count(), 1);
}

#[tokio::test]
async fn inject_does_not_wake_idle_driver() {
    let stream = MockStream::scripted(vec![text_turn("never")]);
    let runtime = Arc::new(AgentRuntime::new(AgentDeps {
        provider: Arc::new(FixedResolver(stream)),
        tools: Some(Arc::new(NoTools(Arc::new(Mutex::new(Vec::new()))))),
    }));
    // next-step 不唤醒：prompt 空 → 不开轮。
    runtime.inject(AgentMessage::user_text("lurking")).expect("inject ok");
    let out = runtime.run(input_with_prompt("")).await.expect("run ok");
    assert_eq!(out.output, "");
    assert_eq!(out.reason, TurnReason::Completed);
    // 消息保留在 inbox（未被消费），等待后续 step 领取。
    assert!(runtime.inbox().unwrap().has_next_step());
}

#[tokio::test]
async fn steer_wakes_idle_driver_into_step_batch() {
    let stream = MockStream::scripted(vec![text_turn("steered")]);
    let runtime = Arc::new(AgentRuntime::new(AgentDeps {
        provider: Arc::new(FixedResolver(Arc::clone(&stream))),
        tools: Some(Arc::new(NoTools(Arc::new(Mutex::new(Vec::new()))))),
    }));
    // next-step + 唤醒：prompt 空 → 从 next-step 整批开轮。
    runtime.steer(AgentMessage::user_text("step-in")).expect("steer ok");
    let out = runtime.run(input_with_prompt("")).await.expect("run ok");
    assert_eq!(out.output, "steered");
    assert_eq!(out.messages[0], AgentMessage::user_text("step-in"));
    assert_eq!(stream.request_count(), 1);
}

#[test]
fn snapshot_reports_aggregated_state() {
    let state = Arc::new(Mutex::new(ava_harness::agent_runtime::ProgressState::default()));
    let sink = sink_chain(Vec::new(), Arc::clone(&state), None);
    sink(AgentEvent::ToolExecutionStart {
        turn: 0,
        step: 0,
        tool_call_id: "c1".into(),
        tool_name: "ReadFile".into(),
        args: serde_json::json!({}),
    });
    let snap = snapshot(&state);
    assert_eq!(snap.tool_count, 1);
    assert_eq!(snap.output, "");
}
