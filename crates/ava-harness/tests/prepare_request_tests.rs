//! H3：请求边界职责收拢——`prepare_request` 钩子每请求一次（对齐 dsh
//! prepareRequest），请求要素透传、模型覆写生效且写回循环持久。

mod common;

use std::sync::{Arc, Mutex};

use common::{collector, full_convert, text_turn, tool_turn, MockStream, TestTool, MODEL};
use tokio_util::sync::CancellationToken;

use ava_harness::hooks::{RequestOverride, RequestPreparation};
use ava_harness::{run_agent_loop, AgentContext, AgentMessage, LoopConfig};
use ava_providers::ReasoningEffort;

#[tokio::test]
async fn prepare_request_runs_once_per_request_with_request_facts() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.system_prompt = Some("sys-prompt".into());
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut config = LoopConfig::new(MODEL, full_convert());
    {
        let calls = Arc::clone(&calls);
        config.hooks.prepare_request =
            Some(Arc::new(move |preparation: RequestPreparation| {
                calls.lock().unwrap().push(preparation);
                Box::pin(async move { None })
                    as futures_util::future::BoxFuture<'static, Option<RequestOverride>>
            }));
    }
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 工具续步两请求 → 钩子两次；要素透传（模型 / system / 工具面）。
    let snapshot = calls.lock().unwrap().clone();
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.iter().all(|p| p.model == MODEL));
    assert!(
        snapshot
            .iter()
            .all(|p| p.system_prompt.as_deref() == Some("sys-prompt"))
    );
    assert!(
        snapshot
            .iter()
            .all(|p| p.tool_definitions.iter().map(|t| t.name.clone()).eq(["echo"]))
    );
    assert_eq!(stream.request_count(), 2);
}

#[tokio::test]
async fn prepare_request_model_override_applies_to_request() {
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.prepare_request = Some(Arc::new(|_: RequestPreparation| {
        Box::pin(async move {
            Some(RequestOverride { model: Some("override-model".into()), ..Default::default() })
        })
    }));
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 覆写生效：实际请求携带覆写模型。
    assert_eq!(stream.last_request().unwrap().model, "override-model");
}

#[tokio::test]
async fn prepare_request_override_persists_across_requests() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    // 首调用覆写，其后观察后续请求从覆写值出发（覆写写回循环）。
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mut config = LoopConfig::new(MODEL, full_convert());
    {
        let seen = Arc::clone(&seen);
        config.hooks.prepare_request = Some(Arc::new(move |preparation: RequestPreparation| {
            seen.lock().unwrap().push(preparation.model);
            Box::pin(async move {
                Some(RequestOverride { model: Some("override-model".into()), ..Default::default() })
            })
        }));
    }
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 第二次调用看到的是覆写值（而非原始配置值），且实际请求一致。
    assert_eq!(*seen.lock().unwrap(), vec![MODEL, "override-model"]);
    assert_eq!(stream.last_request().unwrap().model, "override-model");
}

// system_prompt 覆写仅本请求草稿生效：末请求覆写进入实际请求，但覆写不回写
// 上下文——后续（此处为前序）请求的草稿仍从上下文原值出发。
#[tokio::test]
async fn prepare_request_system_prompt_override_applies_per_request() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        tool_turn(vec![("c2", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.system_prompt = Some("sys-prompt".into());
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    // 第 3 次（末请求）覆写 system_prompt，前两次原样透传。
    let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let mut config = LoopConfig::new(MODEL, full_convert());
    {
        let seen = Arc::clone(&seen);
        config.hooks.prepare_request = Some(Arc::new(move |_: RequestPreparation| {
            let seen = Arc::clone(&seen);
            Box::pin(async move {
                let call_no = seen.lock().unwrap().len();
                seen.lock().unwrap().push(Some("sys-prompt".into()));
                if call_no == 2 {
                    Some(RequestOverride {
                        system_prompt: Some("overridden-sys".into()),
                        ..Default::default()
                    })
                } else {
                    None
                }
            })
        }));
    }
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 三次请求草稿均从上下文原值出发（覆写未回写上下文）。
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            Some("sys-prompt".to_string()),
            Some("sys-prompt".to_string()),
            Some("sys-prompt".to_string()),
        ]
    );
    // 末请求（第 3 次）实际携带覆写值。
    assert_eq!(stream.last_request().unwrap().system_prompt, Some("overridden-sys".into()));
}

// tool_definitions 覆写只收缩下发模型的可见面：实际请求只带过滤后的定义面，
// 但上下文工具实例不动，工具调用照常执行；后续草稿仍暴露全部定义。
#[tokio::test]
async fn prepare_request_tool_definitions_override_filters_request_only() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", Arc::clone(&executed))));
    context.tools.push(Arc::new(TestTool::new("second", Arc::clone(&executed))));
    // 每请求覆写工具定义面：只保留 echo。
    let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let mut config = LoopConfig::new(MODEL, full_convert());
    {
        let seen = Arc::clone(&seen);
        config.hooks.prepare_request = Some(Arc::new(move |preparation: RequestPreparation| {
            let names: Vec<String> =
                preparation.tool_definitions.iter().map(|d| d.name.clone()).collect();
            seen.lock().unwrap().push(names);
            let filtered: Vec<_> =
                preparation.tool_definitions.into_iter().filter(|d| d.name == "echo").collect();
            Box::pin(async move {
                Some(RequestOverride { tool_definitions: Some(filtered), ..Default::default() })
            })
        }));
    }
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    // 每次草稿仍从上下文派生全量定义面（覆写未回写）。
    assert_eq!(
        *seen.lock().unwrap(),
        vec![vec!["echo".to_string(), "second".to_string()], vec!["echo".to_string(), "second".to_string()]]
    );
    // 实际请求只携带过滤后的定义面，且 echo 照常执行。
    let request_tools = stream.last_request().unwrap().tools;
    assert_eq!(
        request_tools.iter().map(|d| d.name.clone()).collect::<Vec<_>>(),
        vec!["echo".to_string()]
    );
    assert_eq!(*executed.lock().unwrap(), vec!["echo".to_string()]);
}

// 参数面覆写（temperature / reasoning_effort / max_tokens）进入实际请求：
// 槽驱动覆写产出，覆写值优先生效。
#[tokio::test]
async fn prepare_request_params_override_applies_to_request() {
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.max_tokens = 100;
    config.temperature = Some(0.5);
    config.reasoning_effort = Some(ReasoningEffort::Low);
    config.hooks.prepare_request = Some(Arc::new(|_: RequestPreparation| {
        Box::pin(async move {
            Some(RequestOverride {
                max_tokens: Some(4096),
                temperature: Some(0.2),
                reasoning_effort: Some(ReasoningEffort::High),
                ..Default::default()
            })
        })
    }));
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    let request = stream.last_request().unwrap();
    assert_eq!(request.max_tokens, 4096);
    assert_eq!(request.temperature, Some(0.2));
    assert_eq!(request.reasoning_effort, Some(ReasoningEffort::High));
}

// 装配期采样参数（temperature / top_p / top_k）整体进入实际请求：模型管理
// 配置的采样值必须在对话路径同样生效（Kimi 3.1 要求 temperature=1）。
#[tokio::test]
async fn assembled_sampling_params_reach_request() {
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.temperature = Some(1.0);
    config.top_p = Some(0.95);
    config.top_k = Some(40);
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    let request = stream.last_request().unwrap();
    assert_eq!(request.temperature, Some(1.0));
    assert_eq!(request.top_p, Some(0.95));
    assert_eq!(request.top_k, Some(40));
}

// 参数面覆写缺席（partial-merge：None 字段不覆盖）时保留装配值。
#[tokio::test]
async fn prepare_request_params_absent_keep_assembled_values() {
    let stream = MockStream::scripted(vec![text_turn("done")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.max_tokens = 100;
    config.temperature = Some(0.5);
    config.reasoning_effort = Some(ReasoningEffort::Low);
    config.hooks.prepare_request = Some(Arc::new(|_: RequestPreparation| {
        Box::pin(async move {
            Some(RequestOverride { model: Some("override-model".into()), ..Default::default() })
        })
    }));
    let cancel = CancellationToken::new();

    run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap();

    let request = stream.last_request().unwrap();
    assert_eq!(request.max_tokens, 100);
    assert_eq!(request.temperature, Some(0.5));
    assert_eq!(request.reasoning_effort, Some(ReasoningEffort::Low));
}
