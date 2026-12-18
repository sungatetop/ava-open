#![allow(deprecated)]
//! M6b 冒烟：写桥 + 读桥在 local 供应商真实 API 下的两轮持久化闭环
//! （按「真实 API 调用」约定执行）。
//!
//! run1（新会话，写桥落盘「暗号」问答）→ SessionStore 重载校验落盘结构 →
//! run2（同 session_id 装配，读桥自动水合 run1 历史）→ 模型须答出 run1 告知
//! 的暗号；run2 经同一 bridge 续写血缘链。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-server --test assembly_bridge_smoke_local -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use ava_harness::{run_agent_loop, AgentEvent, AgentMessage, EventSink};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_server::assembly::{AssemblyDeps, AssemblyInput};
use ava_server::bridges::transcript::TranscriptBridge;
use tokio_util::sync::CancellationToken;

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";
/// 唯一暗号（防模型幻觉/常识兜底）。
const SECRET: &str = "AVA-M6-77Q9Z";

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

/// 复合 sink：写桥（同一 bridge 实例续写血缘链）+ 事件收集器。
fn composite_sink(bridge: &TranscriptBridge) -> (EventSink, Arc<Mutex<Vec<AgentEvent>>>) {
    let events: Arc<Mutex<Vec<AgentEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let bridge_sink = bridge.sink();
    let collected = Arc::clone(&events);
    let sink: EventSink = Arc::new(move |event| {
        collected.lock().unwrap().push(event.clone());
        bridge_sink(event);
    });
    (sink, events)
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
async fn bridge_persists_and_history_hydrates() {
    let ws = std::env::temp_dir().join(format!("ava_bridge_smoke_ws_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_bridge_smoke_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // ---- run1：新会话 + 写桥落盘「项目编号」问答 ----
    let mut out1 = ava_server::assembly::assemble(
        &deps(&ws, &data_dir),
        AssemblyInput {
            workspace_path: ws.clone(),
            session_id: None, // 新会话：读桥空历史
            model: None,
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

    let store = ava_harness::transcript::SessionStore::new(&data_dir, &ws).unwrap();
    let session = store.session(/*resume*/ false).unwrap();
    let bridge = TranscriptBridge::new(session, /*agent_name*/ None);
    let session_id = bridge.session_id();

    let (emit, _events) = composite_sink(&bridge);
    let new1 = run_agent_loop(
        vec![AgentMessage::user_text(format!(
            "请把这个项目编号记下来：{SECRET}。回复\"好的\"即可，不要展开。"
        ))],
        &mut out1.context,
        &out1.config,
        &CancellationToken::new(),
        out1.llm.clone(),
        emit,
    )
    .await
    .unwrap()
    .messages;
    println!("run1 assistant: {}", assistant_text(new1.last().unwrap()));

    // 落盘校验：run1 单文本轮 → [user, assistant, result]。
    let run1 = store.load(&session_id).unwrap().items;
    let types1: Vec<&str> = run1.iter().map(|i| i.item_type.as_str()).collect();
    assert_eq!(
        types1,
        vec!["user", "assistant", "result"],
        "run1 items: {types1:?}"
    );

    // ---- run2：同 session_id 装配 → 读桥自动水合 run1 历史 ----
    let mut out2 = ava_server::assembly::assemble(
        &deps(&ws, &data_dir),
        AssemblyInput {
            workspace_path: ws.clone(),
            session_id: Some(session_id.clone()),
            model: None,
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
    assert_eq!(
        out2.context.messages.len(),
        2,
        "run1 历史（user + assistant）应水合进上下文"
    );

    // 续写同一 bridge：run2 的问答追加进同一 JSONL（血缘延续）。
    let (emit, _events) = composite_sink(&bridge);
    let new2 = run_agent_loop(
        vec![AgentMessage::user_text(
            "我上一条消息里告诉你的项目编号是什么？直接给出编号本身。",
        )],
        &mut out2.context,
        &out2.config,
        &CancellationToken::new(),
        out2.llm.clone(),
        emit,
    )
    .await
    .unwrap()
    .messages;

    // 模型答出 run1 告知的暗号（真实跨轮持久化闭环）。
    let final_text = assistant_text(new2.last().unwrap());
    assert!(final_text.contains(SECRET), "final: {final_text}");
    println!("run2 assistant: {final_text}");

    // 全量落盘：run1 + run2 共 6 items，顺序与状态正确。
    let all = store.load(&session_id).unwrap().items;
    let types: Vec<&str> = all.iter().map(|i| i.item_type.as_str()).collect();
    assert_eq!(
        types,
        vec!["user", "assistant", "result", "user", "assistant", "result"],
        "all items: {types:?}"
    );
    // run1 user 提问正文含暗号（落盘内容可达校验）。
    let first_user = &all[0].message.as_ref().unwrap().content[0];
    let ava_harness::transcript::TranscriptBlock::Text { text } = first_user else {
        panic!("expected text block");
    };
    assert!(text.contains(SECRET), "run1 user: {text}");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
