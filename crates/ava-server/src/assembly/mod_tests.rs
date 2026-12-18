//! `mod` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::test_support::FakeProvider;
use super::*;
use crate::mcp::McpManager;
use crate::plugins::PluginManager;
use crate::providers::router::entry_from_input;
use ava_harness::message::{AgentMessage, CustomMessage};
use ava_providers::{ContentBlock, InputContentBlock, InputMessage, Role};
use serial_test::serial;

/// 注册单条模型路由（v14 后无前缀兜底，resolve 只查 models 索引）。
fn register_prov_a(router: &mut ProviderRouter) {
    let rec = crate::providers::ModelRecord {
        id: "prov-a:model-a".into(),
        provider_name: "prov-a".into(),
        model_id: "model-a".into(),
        display_name: "model-a".into(),
        base_url: Some("http://localhost/v1".into()),
        protocol: None,
        kind: "chat".into(),
        entry: entry_from_input("prov-a", "model-a".to_string(), None, None),
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    };
    router.register_route_model(rec, Arc::new(FakeProvider { vision: false }));
}

#[test]
#[serial]
fn basic_convert_filters_custom_and_flattens_tool_result() {
    let convert = basic_convert_to_llm();
    let out = convert(&[
        AgentMessage::user_text("hi"),
        AgentMessage::Custom(CustomMessage {
            kind: "notice".into(),
            payload: serde_json::Value::Null,
        }),
        AgentMessage::ToolResult(ava_harness::message::ToolResultMessage {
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

#[tokio::test]
async fn assembles_loop_config_and_context() {
    let ws = std::env::temp_dir().join(format!("ava_assembly_mod_ws_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_assembly_mod_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let mut router = ProviderRouter::new();
    register_prov_a(&mut router);
    let deps = AssemblyDeps {
        data_dir: data_dir.clone(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(&data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: "prov-a:model-a".into(),
        mcp: Arc::new(McpManager::new(&ws, false)),
        plugins: Arc::new(PluginManager::new(&data_dir, &ws)),
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    };
    let input = AssemblyInput {
        workspace_path: ws.clone(),
        session_id: None,
        model: Some("prov-a:model-a".into()),
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope: AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: None,
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    };
    let out = assemble(&deps, input).await.expect("assemble");
    // 覆盖模型剥前缀进 LoopConfig；messages 空（M6 接 transcript）。
    assert_eq!(out.config.model, "model-a");
    assert_eq!(out.config.max_tool_steps, None);
    assert_eq!(out.context.messages, Vec::new());
    assert!(out
        .context
        .system_prompt
        .as_ref()
        .is_some_and(|s| !s.is_empty()));
    assert!(!out.context.tools.is_empty());
    // 注册表随产物输出（未门控时激活集 = 全量注册面）。
    assert!(!out.registry.names().is_empty());
    drop(out);
    drop(deps);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn gating_filters_active_tools_and_registry_stays_full() {
    let ws = std::env::temp_dir().join(format!("ava_assembly_mod_gate_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_assembly_mod_gate_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let mut router = ProviderRouter::new();
    register_prov_a(&mut router);
    let deps = AssemblyDeps {
        data_dir: data_dir.clone(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(&data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: "prov-a:model-a".into(),
        mcp: Arc::new(McpManager::new(&ws, false)),
        plugins: Arc::new(PluginManager::new(&data_dir, &ws)),
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    };
    // 黑名单剔除内置 shell 工具（Windows "PowerShell" / 其他 "Bash"）；
    // 白名单交集生效；注册表保持全量。
    let shell_name = if cfg!(windows) { "PowerShell" } else { "Bash" };
    let input = AssemblyInput {
        workspace_path: ws.clone(),
        session_id: None,
        model: Some("prov-a:model-a".into()),
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope: AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: Some([shell_name.to_string()].into_iter().collect()),
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    };
    let out = assemble(&deps, input).await.expect("assemble");
    assert_eq!(out.context.tools.len(), 1);
    assert_eq!(out.context.tools[0].definition().name, shell_name);
    assert!(out.registry.names().len() > 1, "registry should stay full");
    drop(out);

    let input = AssemblyInput {
        workspace_path: ws.clone(),
        session_id: None,
        model: None,
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope: AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: None,
        excluded_tools: [shell_name.to_string()].into_iter().collect(),
        tool_search_mode: ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    };
    let out = assemble(&deps, input).await.expect("assemble");
    assert!(
        out.context
            .tools
            .iter()
            .all(|t| t.definition().name != shell_name),
        "excluded tool must not be active"
    );
    assert!(
        out.registry.get(shell_name).is_some(),
        "registry keeps excluded entry"
    );
    drop(out);
    drop(deps);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn selection_refresh_and_resolve_added_tools_wiring() {
    let ws = std::env::temp_dir().join(format!("ava_assembly_mod_p4_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_assembly_mod_p4_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let mut router = ProviderRouter::new();
    register_prov_a(&mut router);
    let deps = AssemblyDeps {
        data_dir: data_dir.clone(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(&data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: "prov-a:model-a".into(),
        mcp: Arc::new(McpManager::new(&ws, false)),
        plugins: Arc::new(PluginManager::new(&data_dir, &ws)),
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    };
    // P4 动态源 refresh（§5.7）：显式选集激活（测试环境无 Mcp/Plugin 源，
    // merge 为 no-op），未知名忽略。
    let hook = {
        let input = AssemblyInput {
            workspace_path: ws.clone(),
            session_id: None,
            model: Some("prov-a:model-a".into()),
            reasoning_effort: None,
            agent_prompt: None,
            subagent: None,
            steering: None,
            scope: AssemblyScope::Session,
            todo_store_path: None,
            todo_event_sink: None,
        turn_probe: None,
            active_tools: Some(vec!["WebFetch".to_string(), "Ghost".to_string()]),
            allowed_tools: None,
            excluded_tools: std::collections::HashSet::new(),
            tool_search_mode: ToolSearchMode::Off,
            exec_mode_source: None,
            shell_escalator: None,
        };
        let out = assemble(&deps, input).await.expect("assemble");
        let names: Vec<String> = out
            .context
            .tools
            .iter()
            .map(|t| t.definition().name)
            .collect();
        assert_eq!(names, vec!["WebFetch".to_string()]);
        out.config.hooks.resolve_added_tools.expect("hook")
    };
    // P4 宿主解析（§5.4）：按名查注册表，未知名忽略。
    let added = hook(&["WebFetch".to_string(), "Ghost".to_string()]);
    assert_eq!(
        added
            .iter()
            .map(|t| t.definition().name)
            .collect::<Vec<_>>(),
        vec!["WebFetch".to_string()]
    );

    // 宿主解析叠加本次装配门控：白名单外的引入名不生效。
    let input = AssemblyInput {
        workspace_path: ws.clone(),
        session_id: None,
        model: None,
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope: AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: Some(["WebFetch".to_string()].into_iter().collect()),
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    };
    let out = assemble(&deps, input).await.expect("assemble");
    let hook = out.config.hooks.resolve_added_tools.clone().expect("hook");
    let added = hook(&["WebFetch".to_string(), "GetGoal".to_string()]);
    assert_eq!(
        added
            .iter()
            .map(|t| t.definition().name)
            .collect::<Vec<_>>(),
        vec!["WebFetch".to_string()]
    );
    drop(out);
    drop(deps);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
