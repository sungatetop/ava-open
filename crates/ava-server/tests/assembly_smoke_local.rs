//! M5b 冒烟：`assembly::assemble` 产物 + local 供应商真实 API（不经 mock，
//! 按「真实 API 调用」约定执行）。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-server --test assembly_smoke_local -- --ignored --nocapture`
//!
//! 验证点：装配路径端到端（provider 解析 → 工具面 → system_prompt → loop）——
//! 文本轮（默认模型路径 + 流式 delta）、工具轮（`provider:` 前缀路径 + 真实
//! ReadFile 执行与结果回填）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ava_harness::{run_agent_loop, AgentEvent, AgentMessage, EventSink};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_server::assembly::{AssemblyDeps, AssemblyInput};
use tokio_util::sync::CancellationToken;

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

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
    let ws = std::env::temp_dir().join(format!("ava_asm_smoke_ws_{tag}_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_asm_smoke_data_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    (ws, data_dir)
}

/// 装配依赖：ProviderRouter 注册 local 供应商（真实 OpenAiClient），其余最小面。
fn deps(ws: &Path, data_dir: &Path) -> AssemblyDeps {
    let mut router = ava_server::providers::ProviderRouter::new();
    router.register_openai_route(
        "local",
        MODEL,
        BASE_URL,
        Arc::new(OpenAiClient::new(OpenAiConfig::new(
            BASE_URL,
            Some(API_KEY.into()),
        ))),
    );
    AssemblyDeps {
        data_dir: data_dir.to_path_buf(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: format!("local:{MODEL}"),
        mcp: Arc::new(ava_server::mcp::McpManager::new(ws, false)),
        plugins: Arc::new(ava_server::plugins::PluginManager::new(data_dir, ws)),
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    }
}

/// assistant 文本聚合（各 Text 块拼接）。
fn assistant_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .filter_map(|b| match b {
                ava_providers::ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn assembly_text_turn() {
    let (ws, data_dir) = temp_dirs("text");
    let mut out = ava_server::assembly::assemble(
        &deps(&ws, &data_dir),
        AssemblyInput {
            workspace_path: ws.clone(),
            session_id: Some("smoke-text".into()),
            model: None, // 走 default_model 解析路径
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
        },
    )
    .await
    .unwrap();
    // 装配面校验：system_prompt 含工作区路径；内置 ReadFile 已挂载。
    let system_prompt = out.context.system_prompt.clone().unwrap_or_default();
    assert!(
        system_prompt.contains(ws.to_string_lossy().as_ref()),
        "system_prompt: {system_prompt}"
    );
    assert!(out
        .context
        .tools
        .iter()
        .any(|t| t.definition().name == "ReadFile"));

    let (emit, events) = event_collector();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text("用一句话介绍你自己")],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        emit,
    )
    .await
    .unwrap()
    .messages;

    // 落定：prompt + assistant 回复（new_messages 含 prompts），非空文本。
    assert_eq!(new_messages.len(), 2);
    assert!(matches!(&new_messages[0], AgentMessage::User(_)));
    let text = assistant_text(&new_messages[1]);
    assert!(
        !text.trim().is_empty(),
        "assistant text should not be empty"
    );
    // 流式：MessageUpdate 增量确已发射。
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEvent::MessageUpdate { .. })),
        "expected streaming MessageUpdate events"
    );
    println!("assistant: {text}");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn assembly_readfile_tool_turn() {
    let (ws, data_dir) = temp_dirs("tool");
    // 工作区落一个带唯一令牌的文件，供 ReadFile 读取与断言（防模型幻觉）。
    let note_path = ws.join("ava-smoke-note.txt");
    std::fs::write(
        &note_path,
        "第一行：装配层冒烟\n最后一行：AVA-SMOKE-77Q9Z\n",
    )
    .unwrap();

    let mut out = ava_server::assembly::assemble(
        &deps(&ws, &data_dir),
        AssemblyInput {
            workspace_path: ws.clone(),
            session_id: Some("smoke-tool".into()),
            model: Some(format!("local:{MODEL}")), // 走 provider: 前缀解析路径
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
        },
    )
    .await
    .unwrap();

    let (emit, events) = event_collector();
    let new_messages = run_agent_loop(
        vec![AgentMessage::user_text(format!(
            "调用 ReadFile 工具读取文件 {}，然后告诉我文件里的验证令牌（AVA- 开头）",
            note_path.display()
        ))],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        emit,
    )
    .await
    .unwrap()
    .messages;

    // ReadFile 确被执行。
    assert!(
        events.lock().unwrap().iter().any(|e| matches!(&e,
            AgentEvent::ToolExecutionStart { tool_name, .. } if tool_name == "ReadFile")),
        "expected ReadFile ToolExecutionStart"
    );

    // 工具结果含文件真实内容（唯一令牌），其后有总结轮 assistant。
    let tool_result_index = new_messages
        .iter()
        .position(|m| matches!(m, AgentMessage::ToolResult(_)))
        .expect("tool result should be appended");
    let tool_text = match &new_messages[tool_result_index] {
        AgentMessage::ToolResult(t) => t
            .content
            .iter()
            .filter_map(|b| match b {
                ava_providers::ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    assert!(
        tool_text.contains("AVA-SMOKE-77Q9Z"),
        "tool result: {tool_text}"
    );
    assert!(
        new_messages[tool_result_index + 1..]
            .iter()
            .any(|m| matches!(m, AgentMessage::Assistant(_))),
        "assistant should continue after tool result"
    );

    // 最终回复报出令牌（经模型读取工具结果后的真实转述）。
    let final_text = new_messages
        .iter()
        .rev()
        .map(assistant_text)
        .find(|t| !t.trim().is_empty())
        .expect("assistant should report the token");
    assert!(
        final_text.contains("AVA-SMOKE-77Q9Z"),
        "final: {final_text}"
    );
    println!("assistant: {final_text}");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
