#![allow(deprecated)]
//! `sink` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::message::AssistantMessage;
use ava_harness::AgentToolResult;
use ava_providers::Usage;
use serde_json::json;
use serial_test::serial;

type Emitted = Arc<Mutex<Vec<SessionEvent>>>;
type SubEmitted = Arc<Mutex<Vec<SessionEvent>>>;

fn temp_bridge(tag: &str) -> TranscriptBridge {
    let dir = std::env::temp_dir().join(format!("ava_sink_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    TranscriptBridge::shared(
        Arc::new(Mutex::new(
            ava_harness::transcript::Session::start(&dir, &dir).unwrap(),
        )),
        None,
    )
}

fn collector() -> (SessionEventEmitter, Emitted) {
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&emitted);
    let emit: SessionEventEmitter = Arc::new(move |e: &SessionEvent| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(e.clone());
    });
    (emit, emitted)
}

fn sub_collector() -> (SubagentEmitter, SubEmitted) {
    let emitted: SubEmitted = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&emitted);
    let emit: SubagentEmitter = Arc::new(move |e: &SessionEvent| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(e.clone());
    });
    (emit, emitted)
}

fn ctx(bridge: TranscriptBridge, emit: SessionEventEmitter) -> RunSinkCtx {
    let turn_uuid = ava_harness::transcript::next_uuid();
    bridge.begin_user_sequence(0, turn_uuid.clone());
    RunSinkCtx {
        session_id: "s1".into(),
        scope: Mutex::new(RunScope {
            run_id: "run-1".into(),
            input_text: "你好".into(),
            source: RunSource::User,
            turn_uuid,
            initial_user_count: 1,
            cancel: CancellationToken::new(),
            max_window: 4096,
            changes: None,
        }),
        bridge,
        emit,
        pending: None,
        subagent: None,
        skill: None,
        compaction: None,
        goal: None,
        projection: standalone_projection(),
        suppress_agent_end: AtomicBool::new(false),
    }
}

/// 未接线 transcript 的独立投影驱动器（goal=None 测试用；TurnStats 差值恒 0）。
fn standalone_projection() -> Arc<Mutex<crate::session_projection::SessionProjectionDriver>> {
    Arc::new(Mutex::new(
        crate::session_projection::SessionProjectionDriver::new(
            ava_harness::transcript::projection::SessionHeader::default(),
        ),
    ))
}

/// 会话 + 投影驱动器 + 观察者接线（goal 资源闸门测试用）：result item 落盘
/// 即折叠进驱动器，与生产装配（handle_assembly）同构。
fn session_with_projection(
    dir: &std::path::Path,
) -> (
    Arc<Mutex<ava_harness::transcript::Session>>,
    Arc<Mutex<crate::session_projection::SessionProjectionDriver>>,
) {
    let session = Arc::new(Mutex::new(
        ava_harness::transcript::Session::start(dir, dir).unwrap(),
    ));
    let header = ava_harness::transcript::projection::SessionHeader::from_session(
        &session.lock().unwrap_or_else(PoisonError::into_inner),
    );
    let projection = Arc::new(Mutex::new(
        crate::session_projection::SessionProjectionDriver::new(header),
    ));
    {
        let s = Arc::clone(&session);
        let p = Arc::clone(&projection);
        s.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add_observer(Arc::new(
                move |item: &ava_harness::transcript::TranscriptItem| {
                    p.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .on_append(item);
                },
            ));
    }
    (session, projection)
}

fn assistant(text: &str, usage: Usage) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![ContentBlock::Text { text: text.into() }],
        usage,
        ..AssistantMessage::empty("m")
    })
}

fn types(events: &[SessionEvent]) -> Vec<String> {
    serde_json::to_value(events)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        // 过滤投影帧（message_upserted）：本文件锚定 Loop/Domain 映射序；投影
        // 下发（与 reload 同源 item_to_message）的载荷与时序由 e2e 断言覆盖。
        .filter(|e| e["type"] != "message_upserted")
        .map(|e| e["type"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// 过滤投影帧后的事件视图（索引式断言用；理由同 [`types`]）。
fn loop_domain(events: &[SessionEvent]) -> Vec<SessionEvent> {
    events
        .iter()
        .filter(|e| !matches!(e, SessionEvent::Message { .. }))
        .cloned()
        .collect()
}

#[test]
#[serial]
fn full_run_maps_to_engine_shaped_sequence() {
    let bridge = temp_bridge("full");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::AgentStart);
    run(AgentEvent::TurnStart { turn: 1 });
    // 工具步收口（step_end 恒发）。
    run(AgentEvent::StepStart { turn: 1, step: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("你好"),
    });
    run(AgentEvent::MessageUpdate {
        message: AssistantMessage::empty("m"),
        delta: StreamDelta::Text { text: "你".into() },
    });
    run(AgentEvent::MessageUpdate {
        message: AssistantMessage::empty("m"),
        delta: StreamDelta::Thinking {
            thinking: "想".into(),
        },
    });
    run(AgentEvent::MessageEnd {
        message: assistant(
            "查一下",
            Usage {
                input_tokens: 90,
                output_tokens: 10,
                ..Default::default()
            },
        ),
    });
    run(AgentEvent::ToolExecutionStart {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "ReadFile".into(),
        args: json!({"path": "a"}),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "ReadFile".into(),
        result: AgentToolResult::text("内容"),
        is_error: false,
    });
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 1,
        usage: Usage::default(),
    });
    run(AgentEvent::StepStart { turn: 1, step: 2 });
    run(AgentEvent::MessageEnd {
        message: assistant(
            "完成",
            Usage {
                input_tokens: 100,
                output_tokens: 5,
                ..Default::default()
            },
        ),
    });
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 2,
        usage: Usage::default(),
    });
    run(AgentEvent::TurnEnd {
        turn: 1,
        reason: TurnReason::Completed,
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Completed,
    });

    // 发射序：turn_start → delta×2 → usage_updated → assistant_message →
    // tool_start/end → step_end（step 1 收口）→ usage_updated →
    // assistant_message → step_end（step 2 收口）→ turn_end → run_end。
    assert_eq!(
        types(&emitted.lock().unwrap_or_else(PoisonError::into_inner)),
        vec![
            "turn_start",
            "assistant_delta",
            "reasoning_delta",
            "usage_updated",
            "assistant_message",
            "tool_start",
            "tool_end",
            "step_end",
            "usage_updated",
            "assistant_message",
            "step_end",
            "turn_end",
            "run_end",
        ]
    );
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    // turn_start：uuid 与主输入 item 同源（RFC R2）。
    let v = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(v["input"], json!("你好"));
    assert_eq!(v["source"], json!("user"));
    let turn_uuid = v["uuid"].as_str().unwrap().to_string();
    // usage_updated（第二次）：run 内累计 190/15；context = 末次调用快照。
    let v = serde_json::to_value(&events[8]).unwrap();
    assert_eq!(
        v["usage"],
        json!({"input_tokens": 190, "output_tokens": 15, "cached_tokens": 0, "cost_usd": 0.0})
    );
    assert_eq!(v["context"]["used_tokens"], json!(100));
    assert_eq!(v["context"]["max_tokens"], json!(4096));
    assert_eq!(v["context"]["used_percent"], json!(2));
    // run_end：completed + usage 累计 + result item 同源 uuid（iterations =
    // 完成 turn 数）。
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["outcome"], json!("completed"));
    assert_eq!(v["iterations"], json!(1));
    assert_eq!(v["usage"]["input_tokens"], json!(190));
    let result_uuid = v["uuid"].as_str().unwrap().to_string();
    // 落盘对照：user + assistant + tool_result + assistant + result
    // （tool result 的 item_type 与 transcript 桥口径一致为 "assistant"，
    // 块类型区分；uuid 同源）。
    let items = sink.ctx.bridge.items();
    let item_types: Vec<&str> = items.iter().map(|i| i.item_type.as_str()).collect();
    assert_eq!(
        item_types,
        vec!["user", "assistant", "assistant", "assistant", "result"]
    );
    assert!(
        matches!(
            items[2].message.as_ref().map(|m| m.content.as_slice()),
            Some([
                ava_harness::transcript::TranscriptBlock::ToolResult { .. },
                ..
            ])
        ),
        "items[2] 为工具结果 item（块类型 ToolResult）"
    );
    assert_eq!(items[0].uuid.as_deref(), Some(turn_uuid.as_str()));
    assert_eq!(
        items.last().unwrap().uuid.as_deref(),
        Some(result_uuid.as_str())
    );
    assert_eq!(items.last().unwrap().result.as_deref(), Some("completed"));
}

#[test]
#[serial]
fn todo_write_tool_end_emits_todo_updated() {
    // TodoWrite 成功落定 → tool_end 后追加 todo_updated：由结果携带的
    // presentation 声明驱动（meta 声明制，sink 不再特判工具名）。
    let bridge = temp_bridge("todo");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    let todos = json!([
        { "id": "todo-1", "content": "a", "activeForm": "Do a", "status": "in_progress" },
        { "id": "todo-2", "content": "b", "activeForm": "Do b", "status": "pending" }
    ]);
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "TodoWrite".into(),
        result: AgentToolResult {
            details: json!({
                "oldTodos": [],
                "newTodos": todos,
                "verificationNudgeNeeded": null,
                "presentation": [{ "type": "todos", "todos": todos }]
            }),
            ..AgentToolResult::text("ok")
        },
        is_error: false,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert_eq!(types(&events), vec!["tool_end", "todo_updated"]);
    assert_eq!(
        serde_json::to_value(events.last().unwrap()).unwrap(),
        json!({ "type": "todo_updated", "todos": todos })
    );

    // 失败/非声明结果不推送（无 presentation 声明 → 无派生事件）。
    for (tag, tool_name, is_error) in [
        ("todo_err", "TodoWrite", true),
        ("other", "ReadFile", false),
    ] {
        let bridge = temp_bridge(tag);
        let (emit, emitted) = collector();
        let sink = RunSink::new(ctx(bridge, emit));
        let run = sink.sink();
        run(AgentEvent::ToolExecutionEnd {
            turn: 1,
            step: 1,
            tool_call_id: "t1".into(),
            tool_name: tool_name.into(),
            result: AgentToolResult::text("ok"),
            is_error,
        });
        assert_eq!(
            types(&emitted.lock().unwrap_or_else(PoisonError::into_inner)),
            vec!["tool_end"],
            "{tag} 不应发射 todo_updated"
        );
    }
}

#[test]
#[serial]
fn error_and_abort_paths_match_engine_terminal_semantics() {
    // Error 轮：不落 assistant、无独立 error 事件，错误详情随 run_end 携带
    //（step_end 恒发；AgentEnd → run_end(model_error)）。
    let bridge = temp_bridge("error");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::AgentStart);
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("hi"),
    });
    let error_message = AgentMessage::Assistant(AssistantMessage {
        stop_reason: StopReason::Error,
        error_message: Some("boom".into()),
        ..AssistantMessage::empty("m")
    });
    run(AgentEvent::MessageEnd {
        message: error_message,
    });
    // 错误步收口：step_end finally 语义恒发。
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 1,
        usage: Usage::default(),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Error,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert_eq!(
        types(&events),
        vec!["turn_start", "step_end", "run_end"],
        "Error 轮无 usage/assistant 事件，终态 run_end 单帧"
    );
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["outcome"], json!("model_error"));
    assert_eq!(v["errors"], json!(["boom"]));
    let items = sink.ctx.bridge.items();
    assert_eq!(items.len(), 2, "Error assistant 不落盘，仅 user + result");
    // 错误详情随 model_error result item 落盘（对齐 claude-code errors[]），
    // 恢复后错误通知可展示真实报文。
    assert_eq!(items[1].result.as_deref(), Some("model_error"));
    assert_eq!(items[1].error.as_deref(), Some("boom"));

    // 取消：AgentEnd → run_end(interrupted) 单帧终态。
    let bridge = temp_bridge("abort");
    let (emit, emitted) = collector();
    let c = ctx(bridge, emit);
    c.scope
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .cancel
        .cancel();
    let sink = RunSink::new(c);
    let run = sink.sink();
    run(AgentEvent::AgentStart);
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("hi"),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Aborted,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert_eq!(types(&events), vec!["turn_start", "run_end"]);
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["outcome"], json!("interrupted"));
}

#[test]
#[serial]
fn max_turns_and_denied_and_worker_fail() {
    // max_turns：内核 TurnReason=LimitReached → max_turns_exceeded。
    let bridge = temp_bridge("max");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("hi"),
    });
    run(AgentEvent::ToolExecutionStart {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "ReadFile".into(),
        args: json!({}),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "ReadFile".into(),
        result: AgentToolResult::text("ok"),
        is_error: false,
    });
    // 工具步收口（step_end finally 语义恒发）。
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 1,
        usage: Usage::default(),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::LimitReached,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["outcome"], json!("max_turns_exceeded"));

    // denied：is_error=true + reason + result=None + pending 表按工具名清理。
    let pending: Arc<PendingTable> = Arc::new(PendingTable::new(HashMap::new()));
    track_pending(
        &pending,
        "s1",
        &SessionEvent::PermissionRequired {
            request: ava_harness::tools::PermissionRequest {
                tool_name: "WriteFile".into(),
                arguments: json!({}),
                reason: "write".into(),
                tool_call_id: Some("t2".into()),
                source_agent_id: None,
            },
        },
    );
    let bridge = temp_bridge("deny");
    let (emit, emitted) = collector();
    let mut c = ctx(bridge, emit);
    c.pending = Some(Arc::clone(&pending));
    let sink = RunSink::new(c);
    let run = sink.sink();
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("hi"),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t2".into(),
        tool_name: "WriteFile".into(),
        result: AgentToolResult::text("denied by user"),
        is_error: true,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["is_error"], json!(true));
    assert_eq!(v["reason"], json!("denied by user"));
    assert_eq!(v["result"], serde_json::Value::Null);
    assert!(
        pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get("s1")
            .is_none_or(Vec::is_empty),
        "denied 后 pending 表清理"
    );

    // Worker 失败：终态随 presentation 声明派发（task_end 2/3 态合并；
    // Started 仍由 ToolExecutionStart 边界识别合成）。
    let bridge = temp_bridge("worker");
    let (emit, emitted) = collector();
    let mut c = ctx(bridge, emit);
    let (sub_emit, sub_emitted) = sub_collector();
    c.subagent = Some(sub_emit);
    let sink = RunSink::new(c);
    let run = sink.sink();
    run(AgentEvent::ToolExecutionStart {
        turn: 1,
        step: 1,
        tool_call_id: "w1".into(),
        tool_name: "Worker".into(),
        args: json!({"prompt": "a"}),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "w1".into(),
        tool_name: "Worker".into(),
        result: AgentToolResult {
            content: vec![ContentBlock::Text {
                text: "boom".into(),
            }],
            details: json!({
                "presentation": [
                    { "type": "task_end", "task_id": "w-9", "outcome": "failed", "error": "boom" }
                ]
            }),
            terminate: false,
            added_tool_names: Vec::new(),
        },
        is_error: true,
    });
    let sub = sub_emitted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(sub.len(), 2, "编排工具启动即发 Started，终态随声明派发");
    assert!(
        matches!(&sub[0], SessionEvent::SubagentStarted { label } if label == "Worker"),
        "Started 语义对齐 emit_subagent_started 边界识别"
    );
    assert!(
        matches!(&sub[1], SessionEvent::TaskEnd { task_id, outcome, error }
            if task_id == "w-9" && outcome == "failed" && error.as_deref() == Some("boom")),
        "task_end 声明 → TaskEnd 领域事件（outcome/error 直传）"
    );
    let _ = emitted;
}

#[test]
#[serial]
fn steering_injection_emits_input_injected_with_source_uuid() {
    let bridge = temp_bridge("steer");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("主输入"),
    });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("插话"),
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert_eq!(types(&events), vec!["turn_start", "input_injected"]);
    let v = serde_json::to_value(&events[1]).unwrap();
    assert_eq!(v["text"], json!("插话"));
    let items = sink.ctx.bridge.items();
    assert_eq!(items.len(), 2);
    // uuid 与落盘 user item 同源。
    assert_eq!(v["uuid"].as_str(), items[1].uuid.as_deref());
}

#[test]
#[serial]
fn meta_run_turn_start_uses_meta_item_uuid_and_source() {
    let bridge = temp_bridge("meta");
    let (emit, emitted) = collector();
    let c = ctx(bridge, emit);
    {
        let mut scope = c.scope.lock().unwrap_or_else(PoisonError::into_inner);
        scope.source = RunSource::Meta;
        scope.input_text = String::new();
        scope.initial_user_count = 1;
    }
    // meta 轮：单一 prompt 即 meta 消息（begin_user_sequence(1, uuid)）。
    let turn_uuid = c
        .scope
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .turn_uuid
        .clone();
    c.bridge.begin_user_sequence(1, turn_uuid);
    let sink = RunSink::new(c);
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("评估目标"),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Completed,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert_eq!(types(&events)[0], "turn_start");
    let v = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(v["source"], json!("meta"));
    assert_eq!(v["input"], json!(""));
    let items = sink.ctx.bridge.items();
    assert_eq!(items.len(), 2, "meta user item + result");
    assert_eq!(
        items[0].is_meta,
        Some(true),
        "meta 轮主 prompt 落盘带 is_meta"
    );
    // turn_start.uuid 与 meta item uuid 同源（落盘侧生成）。
    assert_eq!(
        v["uuid"].as_str().unwrap(),
        items[0].uuid.as_deref().unwrap()
    );
}

#[test]
#[serial]
fn spawn_agent_result_usage_aggregates_into_run_usage() {
    let bridge = temp_bridge("sub_usage");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("委派"),
    });
    // 主调用自身用量 100/10。
    run(AgentEvent::MessageEnd {
        message: assistant(
            "委派中",
            Usage {
                input_tokens: 100,
                output_tokens: 10,
                ..Default::default()
            },
        ),
    });
    // SpawnAgent 单任务结果：700/50、$0.05（用量经 presentation 声明归集；
    // 声明含 SubagentDone 但本 ctx 无 subagent emitter，静默跳过不 panic）。
    run(AgentEvent::ToolExecutionStart {
        turn: 1,
        step: 1,
        tool_call_id: "s1".into(),
        tool_name: "SpawnAgent".into(),
        args: json!({"prompt": "a"}),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "s1".into(),
        tool_name: "SpawnAgent".into(),
        result: AgentToolResult {
            content: vec![ContentBlock::Text { text: "ok".into() }],
            details: json!({
                "output": "r1",
                "agentId": "a1",
                "presentation": [
                    { "type": "subagent_done", "label": "SpawnAgent", "result": "r1", "agent_id": "a1" },
                    { "type": "subagent_usage", "input_tokens": 700, "output_tokens": 50, "cost_usd": 0.05 }
                ]
            }),
            terminate: false,
            added_tool_names: Vec::new(),
        },
        is_error: false,
    });
    // 收尾调用后：usage_updated 累计 = 主 150/15 + 子 700/50 = 850/65，$0.05。
    run(AgentEvent::MessageEnd {
        message: assistant(
            "完成",
            Usage {
                input_tokens: 50,
                output_tokens: 5,
                ..Default::default()
            },
        ),
    });
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 1,
        usage: Usage::default(),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Completed,
    });

    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["type"], json!("run_end"));
    assert_eq!(
        v["usage"],
        json!({"input_tokens": 850, "output_tokens": 65, "cached_tokens": 0, "cost_usd": 0.05})
    );
}

/// run 收尾经 TurnStats 投影差值同步 goal 资源闸门（投影契约 Phase 2）：
/// result item 落盘即被观察者折叠 → before/after 视图差 → observe_turn_stats
/// 累积落盘，goal_updated Notice 同步旁路广播。装配与生产（handle_assembly
/// 观察者接线）同构。
#[test]
#[serial]
fn run_end_syncs_goal_from_projection_diff() {
    let dir = std::env::temp_dir().join(format!("ava_sink_goal_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (session, projection) = session_with_projection(&dir);
    let bridge = TranscriptBridge::shared(Arc::clone(&session), None);
    let (emit, emitted) = collector();
    // session-bound goal store（与 Session transcript 同路径派生）。
    let sid = bridge.session_id();
    let store = ava_harness::transcript::goal::GoalStore::new(&dir, &dir, Some(&sid));
    store
        .save(&ava_harness::transcript::goal::GoalState::new(
            "目标".into(),
            Some(100_000),
        ))
        .unwrap();
    let goal = Arc::new(GoalFollowUp::new(store, Arc::clone(&emit), true));
    let mut sink_ctx = ctx(bridge, emit);
    sink_ctx.projection = projection;
    sink_ctx.goal = Some(Arc::clone(&goal));
    let sink = RunSink::new(sink_ctx);
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("干"),
    });
    // 主调用 100/10 → context_tokens = 100（首个锚点整段计入 TurnStats）。
    run(AgentEvent::MessageEnd {
        message: assistant(
            "完成",
            Usage {
                input_tokens: 100,
                output_tokens: 10,
                ..Default::default()
            },
        ),
    });
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 1,
        usage: Usage::default(),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Completed,
    });

    // goal 闸门读数与 transcript 重放一致：1 轮 / 100 tokens（首锚整段），
    // 且经 goal.json 持久化（重新构造 store 读回）。
    let reloaded = ava_harness::transcript::goal::GoalStore::new(&dir, &dir, Some(&sid))
        .load()
        .unwrap();
    assert_eq!(reloaded.turns_executed, 1);
    assert_eq!(reloaded.tokens_used, 100);
    assert_eq!(
        reloaded.status,
        ava_harness::transcript::goal::GoalStatus::Active
    );
    // goal_updated Notice 已旁路广播。
    let events = emitted.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(events.iter().any(|e| matches!(
        e,
        SessionEvent::Notice { kind, .. } if kind == "goal_updated"
    )));
}

#[test]
#[serial]
fn non_orchestration_tool_result_does_not_aggregate_usage() {
    let bridge = temp_bridge("sub_usage_neg");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("普通工具"),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "ReadFile".into(),
        result: AgentToolResult {
            content: vec![ContentBlock::Text { text: "x".into() }],
            details: json!({"inputTokens": 999, "outputTokens": 999, "costUsd": 9.9}),
            terminate: false,
            added_tool_names: Vec::new(),
        },
        is_error: false,
    });
    run(AgentEvent::MessageEnd {
        message: assistant("完成", Usage::default()),
    });
    run(AgentEvent::StepEnd {
        turn: 1,
        step: 1,
        usage: Usage::default(),
    });
    run(AgentEvent::AgentEnd {
        messages: vec![],
        reason: TurnReason::Completed,
    });

    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["usage"]["input_tokens"], json!(0), "非编排工具不归集");
}

/// Present 成功宣告 → `deliverables_presented`（turn_uuid 同源、坐标原样；
/// 由 presentation 声明驱动）；失败结果无声明不广播。
#[test]
#[serial]
fn present_result_emits_deliverables_presented() {
    let files =
        json!([{ "path": "E:/ws/report.md", "display": "report.md", "description": "周报" }]);
    let result = AgentToolResult {
        content: vec![ContentBlock::Text {
            text: "Presented report.md".into(),
        }],
        details: json!({
            "files": files,
            "presentation": [{ "type": "deliverables", "files": files }]
        }),
        terminate: false,
        added_tool_names: Vec::new(),
    };

    // 成功路径：事件携带同源 turn_uuid 与文件坐标。
    let bridge = temp_bridge("present_ok");
    let (emit, emitted) = collector();
    let c = ctx(bridge, emit);
    let turn_uuid = c
        .scope
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .turn_uuid
        .clone();
    let sink = RunSink::new(c);
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("交付"),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t1".into(),
        tool_name: "Present".into(),
        result,
        is_error: false,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    let v = serde_json::to_value(events.last().unwrap()).unwrap();
    assert_eq!(v["type"], json!("deliverables_presented"));
    assert_eq!(v["turn_uuid"], json!(turn_uuid));
    assert_eq!(v["files"], files);

    // 失败路径：不广播。
    let bridge = temp_bridge("present_err");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge, emit));
    let run = sink.sink();
    run(AgentEvent::TurnStart { turn: 1 });
    run(AgentEvent::MessageEnd {
        message: AgentMessage::user_text("交付"),
    });
    run(AgentEvent::ToolExecutionEnd {
        turn: 1,
        step: 1,
        tool_call_id: "t2".into(),
        tool_name: "Present".into(),
        result: AgentToolResult::text("Cannot present x: file not found"),
        is_error: true,
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert!(
        !events
            .iter()
            .any(|e| serde_json::to_value(e).unwrap()["type"] == "deliverables_presented"),
        "失败宣告不广播"
    );
}

/// Length 截断且无可见内容（仅 thinking、无工具调用）→ `turn_truncated` 警示
/// notice 落盘 + 实时广播双通道；有正文（部分输出可见）或 EndTurn 不告警。
#[test]
#[serial]
fn length_truncated_without_content_emits_turn_truncated_notice() {
    let thinking_only = |stop: StopReason, text: &str| {
        let mut content = vec![ContentBlock::Thinking {
            thinking: "推理中".into(),
        }];
        if !text.is_empty() {
            content.push(ContentBlock::Text { text: text.into() });
        }
        AgentMessage::Assistant(AssistantMessage {
            content,
            stop_reason: stop,
            ..AssistantMessage::empty("m")
        })
    };
    let is_truncated = |e: &SessionEvent| matches!(e, SessionEvent::Notice { kind, .. } if kind == "turn_truncated");

    // 截断无内容：广播警示 + 落盘 notice item（subtype=turn_truncated）。
    let bridge = temp_bridge("truncated");
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(bridge.clone(), emit));
    let run = sink.sink();
    run(AgentEvent::MessageEnd {
        message: thinking_only(StopReason::Length, ""),
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert!(
        events.iter().any(is_truncated),
        "截断无内容必须广播警示 notice"
    );
    assert!(
        bridge
            .items()
            .iter()
            .any(|i| i.subtype.as_deref() == Some("turn_truncated")),
        "截断警示需落盘 notice item"
    );

    // Length 但有正文：部分输出可见，不告警。
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(temp_bridge("partial"), emit));
    let run = sink.sink();
    run(AgentEvent::MessageEnd {
        message: thinking_only(StopReason::Length, "部分正文"),
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert!(!events.iter().any(is_truncated), "有正文不告警");

    // 正常收尾：不告警。
    let (emit, emitted) = collector();
    let sink = RunSink::new(ctx(temp_bridge("end_turn"), emit));
    let run = sink.sink();
    run(AgentEvent::MessageEnd {
        message: thinking_only(StopReason::EndTurn, ""),
    });
    let events = loop_domain(&emitted.lock().unwrap_or_else(PoisonError::into_inner));
    assert!(!events.iter().any(is_truncated), "EndTurn 不告警");
}
