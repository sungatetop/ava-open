//! M3：边界控制断言——prepare_step step 级插话、prepare_turn 轮输入供给、
//! should_stop_after_turn、prepare_next_turn、max_tool_steps、取消检查点。
//!
//! 文件级放行 unwrap：clippy 的 test 豁免只覆盖 `#[test]` 函数体，
//! 不覆盖测试文件中的普通辅助 fn（与 tests/common/mod.rs 同因）。

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use ava_harness::{
    run_agent_loop, AgentContext, AgentMessage, AgentTool, AgentToolResult, LoopConfig, NextTurn,
    ToolFailure, ToolProgressFn,
};
use common::{
    collector, full_convert, label, scripted_step_batches, scripted_turn_batches, text_turn,
    tool_turn, MockStream, TestTool, MODEL,
};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use ava_providers::{ToolCall, ToolDefinition};

/// 执行工具即取消令牌的工具（验证批次后取消检查点）。
struct CancelTool {
    token: CancellationToken,
}

impl AgentTool for CancelTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "cancelme".into(),
            description: None,
            input_schema: serde_json::json!({ "type": "object" }),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let token = self.token.clone();
        Box::pin(async move {
            token.cancel();
            Ok(AgentToolResult::text("cancelled"))
        })
    }
}

#[tokio::test]
async fn prepare_step_injects_before_request() {
    let stream = MockStream::scripted(vec![text_turn("a")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.prepare_step = Some(scripted_step_batches(vec![
        vec![AgentMessage::user_text("steer")],
        vec![],
    ]));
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

    // step 1 注入插话：本步请求携带 [hi, steer]；单轮单请求（插话不再续轮）。
    assert_eq!(stream.request_count(), 1);
    let request = stream.last_request().unwrap();
    assert_eq!(request.messages.len(), 2);
    assert_eq!(request.messages[1], ava_providers::InputMessage::user_text("steer"));

    // 两条 user 消息公告：初始 prompt + step 注入；run 以 agent_end 收尾。
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.iter().filter(|l| **l == "message_start:user").count(), 2);
    assert_eq!(labels[labels.len() - 1], "agent_end");
}

#[tokio::test]
async fn prepare_step_injects_whole_batch_in_single_step() {
    let stream = MockStream::scripted(vec![text_turn("a")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    // 一次供给返回两条：整批同 step 注入（对齐 dsh inbox claim 全量语义）。
    config.hooks.prepare_step = Some(scripted_step_batches(vec![vec![
        AgentMessage::user_text("s1"),
        AgentMessage::user_text("s2"),
    ]]));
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

    // 整批同 step 注入 → 单轮单请求，消息序 [hi, s1, s2]。
    assert_eq!(stream.request_count(), 1);
    let request = stream.last_request().unwrap();
    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[1], ava_providers::InputMessage::user_text("s1"));
    assert_eq!(request.messages[2], ava_providers::InputMessage::user_text("s2"));
}

#[tokio::test]
async fn follow_up_extends_run_after_stop() {
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.prepare_turn = Some(scripted_turn_batches(vec![
        vec![AgentMessage::user_text("follow")],
        vec![],
    ]));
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

    // 文本轮结束后 prepare_turn 供给 follow-up 续跑一轮；再次停止后供给为
    // 空 → run 收口。
    assert_eq!(stream.request_count(), 2);
    let second = stream.last_request().unwrap();
    assert_eq!(second.messages.last().unwrap(), &ava_providers::InputMessage::user_text("follow"));
}

#[tokio::test]
async fn should_stop_after_turn_stops_run() {
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.should_stop_after_turn =
        Some(Arc::new(|_snapshot| Box::pin(async { true }) as BoxFuture<'static, bool>));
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

    // 首轮 turn_end 后即停，第二次请求不发生。
    assert_eq!(stream.request_count(), 1);
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_start").count(), 1);
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
}

#[tokio::test]
async fn prepare_next_turn_switches_model() {
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.hooks.prepare_next_turn = Some(Arc::new(|_snapshot| {
        Box::pin(async {
            Some(NextTurn { context: None, model: Some("next-model".into()) })
        }) as BoxFuture<'static, Option<NextTurn>>
    }));
    // prepare_next_turn 不主动续轮；用 prepare_turn 触发第二轮。
    config.hooks.prepare_turn = Some(scripted_turn_batches(vec![vec![AgentMessage::user_text("follow")]]));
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

    // 第二次请求使用覆写后的模型。
    assert_eq!(stream.request_count(), 2);
    assert_eq!(stream.last_request().unwrap().model, "next-model");
}

#[tokio::test]
async fn max_tool_steps_caps_tool_rounds() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        tool_turn(vec![("c2", "echo", serde_json::json!({}))]),
        tool_turn(vec![("c3", "echo", serde_json::json!({}))]),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.max_tool_steps = Some(2);
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 两个工具轮后达到上限：第三次请求不发生，run 以 toolResult 收尾（非错误）。
    assert_eq!(stream.request_count(), 2);
    assert_eq!(messages.len(), 5);
    assert!(matches!(messages.last(), Some(AgentMessage::ToolResult(_))));
}

#[tokio::test]
async fn text_turns_do_not_count_toward_max_tool_steps() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "echo", serde_json::json!({}))]),
        text_turn("m1"),
        tool_turn(vec![("c2", "echo", serde_json::json!({}))]),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(TestTool::new("echo", executed)));
    let mut config = LoopConfig::new(MODEL, full_convert());
    config.max_tool_steps = Some(2);
    // step 注入驱动中间的纯文本步（插话步不计数）；turn 1 收口后 prepare_turn
    // 供新轮输入，其工具步计数达上限。
    config.hooks.prepare_step = Some(scripted_step_batches(vec![
        vec![],
        vec![AgentMessage::user_text("s1")],
        vec![],
    ]));
    config.hooks.prepare_turn =
        Some(scripted_turn_batches(vec![vec![AgentMessage::user_text("next")]]));
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 工具轮 1 + 插话文本轮（不计数）+ 工具轮 2（达上限）→ 三次请求。
    assert_eq!(stream.request_count(), 3);
    assert!(matches!(messages.last(), Some(AgentMessage::ToolResult(_))));
}

#[tokio::test]
async fn cancel_before_request_ends_run_aborted() {
    let stream = MockStream::scripted(vec![text_turn("a")]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();
    cancel.cancel();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 请求前取消：合成 Aborted assistant 消息收尾，不发出真实请求；step 事件
    // 照常发射（step_end 为 finally 语义）。
    assert_eq!(stream.request_count(), 0);
    assert_eq!(messages.len(), 2);
    match messages.last() {
        Some(AgentMessage::Assistant(assistant)) => {
            assert_eq!(assistant.stop_reason, ava_harness::StopReason::Aborted);
            assert_eq!(assistant.error_message.as_deref(), Some("aborted before request"));
        }
        other => panic!("expected aborted assistant message, got {other:?}"),
    }
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(
        labels,
        vec![
            "agent_start",
            "message_start:user",
            "message_end:user",
            "turn_start",
            "step_start",
            "message_start:assistant",
            "message_end:assistant",
            "step_end",
            "turn_end",
            "agent_end",
        ]
    );
}

#[tokio::test]
async fn cancel_after_tool_batch_stops_run() {
    let stream = MockStream::scripted(vec![tool_turn(vec![("c1", "cancelme", serde_json::json!({}))])]);
    let (emit, events) = collector();
    let mut context = AgentContext::new();
    let config = LoopConfig::new(MODEL, full_convert());
    let cancel = CancellationToken::new();
    context.tools.push(Arc::new(CancelTool { token: cancel.clone() }));

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 工具执行触发取消：批次落定后即停，无第二次请求。
    assert_eq!(stream.request_count(), 1);
    assert_eq!(messages.len(), 3);
    assert!(matches!(messages.last(), Some(AgentMessage::ToolResult(_))));
    let labels: Vec<String> = events.lock().unwrap().iter().map(label).collect();
    assert_eq!(labels.iter().filter(|l| l.as_str() == "turn_start").count(), 1);
    assert_eq!(labels.last().map(String::as_str), Some("agent_end"));
}

#[tokio::test]
async fn prepare_next_turn_replaces_context_wholesale() {
    let stream = MockStream::scripted(vec![text_turn("a"), text_turn("b")]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    let mut config = LoopConfig::new(MODEL, full_convert());
    // 轮间整体替换上下文（含 system_prompt 与工具集）。
    config.hooks.prepare_next_turn = Some(Arc::new(|_snapshot| {
        Box::pin(async {
            let mut replacement = AgentContext::new();
            replacement.system_prompt = Some("replaced".into());
            replacement.tools.push(Arc::new(TestTool::new("swapped", Arc::new(Mutex::new(Vec::new())))));
            Some(NextTurn { context: Some(replacement), model: None })
        }) as BoxFuture<'static, Option<NextTurn>>
    }));
    config.hooks.prepare_turn = Some(scripted_turn_batches(vec![vec![AgentMessage::user_text("follow")]]));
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

    // 第二次请求使用替换后的 system_prompt 与工具集。
    assert_eq!(stream.request_count(), 2);
    let request = stream.last_request().unwrap();
    assert_eq!(request.system_prompt.as_deref(), Some("replaced"));
    assert_eq!(
        request.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
        vec!["swapped".to_string()]
    );
}

#[tokio::test]
async fn added_tool_names_append_to_context_with_dedup() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    // 引入工具被调用两次（重复引入 echo），随后模型调用被引入的 echo。
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "introducer", serde_json::json!({}))]),
        tool_turn(vec![("c2", "introducer", serde_json::json!({}))]),
        tool_turn(vec![("c3", "echo", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(
        TestTool::new("introducer", executed.clone()).with_added_tools(vec!["echo".into()]),
    ));
    let mut config = LoopConfig::new(MODEL, full_convert());
    // 宿主解析端口：按名查"注册表"（此处仅 echo），未知名忽略。
    let registry: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec!["echo".into()]));
    let echo_executed = executed.clone();
    config.hooks.resolve_added_tools = Some(Arc::new(move |names: &[String]| {
        let registry = registry.lock().unwrap();
        names
            .iter()
            .filter(|name| registry.contains(name))
            .map(|_| Arc::new(TestTool::new("echo", echo_executed.clone())) as Arc<dyn AgentTool>)
            .collect()
    }));
    let cancel = CancellationToken::new();

    let messages = run_agent_loop(
        vec![AgentMessage::user_text("hi")],
        &mut context,
        &config,
        &cancel,
        stream.clone(),
        emit,
    )
    .await
    .unwrap().messages;

    // 引入工具按名去重：context.tools 恰为 introducer + 一个 echo；
    // 引入后的下一轮模型成功调用 echo。
    let tool_names: Vec<String> = context.tools.iter().map(|t| t.definition().name).collect();
    assert_eq!(tool_names, vec!["introducer".to_string(), "echo".to_string()]);
    assert_eq!(*executed.lock().unwrap(), vec!["introducer", "introducer", "echo"]);
    // transcript 记录：两次引入的 toolResult 均携带 added_tool_names（重放一致性）。
    let results: Vec<&ava_harness::ToolResultMessage> = messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(results[0].added_tool_names, vec!["echo".to_string()]);
    assert_eq!(results[1].added_tool_names, vec!["echo".to_string()]);
    assert_eq!(results[2].added_tool_names, Vec::<String>::new());
}

#[tokio::test]
async fn added_tool_names_unknown_names_are_ignored() {
    let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream::scripted(vec![
        tool_turn(vec![("c1", "introducer", serde_json::json!({}))]),
        text_turn("done"),
    ]);
    let (emit, _events) = collector();
    let mut context = AgentContext::new();
    context.tools.push(Arc::new(
        TestTool::new("introducer", executed.clone()).with_added_tools(vec!["ghost".into()]),
    ));
    let mut config = LoopConfig::new(MODEL, full_convert());
    // 宿主注册表无 ghost：解析结果为空（仅注册表内名字生效）。
    config.hooks.resolve_added_tools =
        Some(Arc::new(|_names: &[String]| Vec::<Arc<dyn AgentTool>>::new()));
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

    // 未知名被忽略：工具集不变。
    let tool_names: Vec<String> = context.tools.iter().map(|t| t.definition().name).collect();
    assert_eq!(tool_names, vec!["introducer".to_string()]);
    assert_eq!(*executed.lock().unwrap(), vec!["introducer"]);
}
