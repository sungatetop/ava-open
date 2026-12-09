//! `slash` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn split_cmd_works() {
    assert_eq!(split_cmd("/foo bar baz"), ("/foo".into(), "bar baz".into()));
    assert_eq!(split_cmd("/help"), ("/help".into(), "".into()));
    assert_eq!(split_cmd("/foo  "), ("/foo".into(), "".into()));
}

#[test]
fn loop_interval_parsing() {
    use std::time::Duration;
    assert_eq!(parse_loop_interval("5m"), Some(Duration::from_secs(300)));
    assert_eq!(parse_loop_interval("30s"), Some(Duration::from_secs(30)));
    assert_eq!(parse_loop_interval("1h"), Some(Duration::from_secs(3600)));
    assert_eq!(parse_loop_interval("2d"), Some(Duration::from_secs(172800)));
    assert_eq!(parse_loop_interval(""), None);
    assert_eq!(parse_loop_interval("abc"), None);
    assert_eq!(parse_loop_interval("0m"), None);
    assert_eq!(parse_loop_interval("10x"), None);
}

#[test]
fn plan_mode_runtime_switch() {
    // /plan on 进入只读，/plan off 恢复原模式。
    let session = stub_session();
    handle_plan(Arc::clone(&session), "on");
    {
        let s = session.lock().unwrap();
        assert_eq!(s.permission_mode, "plan");
        assert_eq!(s.pre_plan_mode.as_deref(), Some("default"));
    }
    handle_plan(Arc::clone(&session), "off");
    assert_eq!(session.lock().unwrap().permission_mode, "default");
}

#[test]
fn mode_runtime_switch() {
    let session = stub_session();
    let config = stub_config();
    handle_mode(&config, "acceptEdits", Arc::clone(&session));
    assert_eq!(session.lock().unwrap().permission_mode, "acceptEdits");
    handle_mode(&config, "plan", Arc::clone(&session));
    assert_eq!(session.lock().unwrap().permission_mode, "plan");
}

#[test]
fn tasks_registry_roundtrip() {
    let _guard = task_registry().lock().map(|mut r| r.clear());
    register_task("t1", "bash sleep");
    register_task("t2", "write-file");
    mark_task("t1", TaskState::Done);
    let reg = task_registry().lock().unwrap();
    assert_eq!(reg.len(), 2);
    assert_eq!(reg[0].state, TaskState::Done);
    assert_eq!(reg[1].state, TaskState::Running);
}

#[test]
fn agents_command_lists_and_cancels() {
    // 注入一个临时注册中心并注册一个队友。
    let registry = Arc::new(AgentRegistry::new());
    let id = ava_harness::agents::format_agent_id("researcher", "proj");
    registry.register(&id, "general-purpose", Some("proj".into()), None);
    registry.set_status(&id, ava_harness::agents::AgentStatus::Running, None);
    set_agent_registry(Arc::clone(&registry));

    // /agents list 应打印（此处仅验证不 panic 且能查询到）。
    handle_agents("list");
    assert!(registry.get(&id).is_some());

    // /agents cancel <id>
    handle_agents(&format!("cancel {id}"));
    assert_eq!(registry.get(&id).unwrap().status, ava_harness::agents::AgentStatus::Cancelled);

    // /agents cancel-all
    let id2 = ava_harness::agents::format_agent_id("impl", "proj");
    registry.register(&id2, "general-purpose", Some("proj".into()), None);
    registry.set_status(&id2, ava_harness::agents::AgentStatus::Running, None);
    handle_agents("cancel-all");
    assert_eq!(registry.get(&id2).unwrap().status, ava_harness::agents::AgentStatus::Cancelled);
}

#[test]
fn memory_crud() {
    let tmp = std::env::temp_dir().join(format!("ava_memory_crud_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let cfg = stub_config_with(&tmp, "/tmp/ws-crud");
    handle_memory(&cfg, "add foo bar");
    handle_memory(&cfg, "add baz qux");
    let store = load_memory(&cfg);
    assert_eq!(store.items.len(), 2);
    handle_memory(&cfg, "remove foo");
    let store = load_memory(&cfg);
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].key, "baz");
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---- 构造函数：CliConfig 没有 Default，显式填充 ----
fn stub_config_with(data_dir: &std::path::Path, workspace: &str) -> CliConfig {
    CliConfig {
        base_url: String::new(),
        api_key: String::new(),
        model: "stub".into(),
        workspace: std::path::PathBuf::from(workspace),
        data_dir: data_dir.to_path_buf(),
        resume: false,
        resume_session_id: None,
        fork_session: false,
        output_format: "text".into(),
        no_session_persistence: false,
        max_turns: None,
        max_tokens: 0,
        temperature: None,
        thinking: None,
        reasoning_effort: None,
        system_prompt: None,
        append_system_prompt: None,
        permission_mode: None,
        dangerously_skip_permissions: false,
        tools: None,
        allowed_tools: None,
        disallowed_tools: None,
        permission_rules: vec![],
        json_schema: None,
        max_budget_usd: None,
        debug: false,
        verbose: false,
        prompt: None,
        print: false,
        session_id: None,
        bare: false,
        add_dir: vec![],
        append_system_prompt_file: None,
        agent: None,
    }
}

fn stub_config() -> CliConfig {
    stub_config_with(
        &std::env::temp_dir().join(format!("ava_slash_stub_{}", std::process::id())),
        "/tmp/ws-stub",
    )
}

fn stub_session() -> SessionStateHandle {
    Arc::new(Mutex::new(crate::session::SessionState::default()))
}