//! ava-agents 单元测试：结构化输出提取、TaskRegistry、AgentCatalog / AgentRegistry /
//! MessageBus / 团队工具（task/swarm/worker 工具已迁移至 ava-toolkit）。

use std::sync::Arc;

use ava_harness::agents::{
    AgentCatalog, AgentRegistry, AgentSource, AgentStatus, MessageBus, SubAgentHost,
    SubAgentOptions, SubAgentResult, TaskRegistry, TaskStatus, builtin_agents,
    extract_structured_output, format_agent_id, load_agents_from_dir, multi_agent_tools,
    parse_agent_markdown, parse_agents_json,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::AgentTool;
use ava_providers::types::ToolCall;

/// 原生工具执行 helper：构造 ToolCall 走 AgentTool 契约，返回 details（UI/日志面）。
async fn run(tool: &Arc<dyn AgentTool>, arguments: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

// ---- 结构化输出提取 ------------------------------------------------

#[test]
fn extracts_json_from_fence() {
    let text = "Here is the result:\n```json\n{\"a\": 1, \"b\": [2, 3]}\n```\ndone";
    let v = extract_structured_output(text).unwrap();
    assert_eq!(v["a"], json!(1));
    assert_eq!(v["b"], json!([2, 3]));
}

#[test]
fn extracts_balanced_object_from_bare_text() {
    let text = "The answer is {\"name\": \"x\", \"nested\": {\"k\": 1}} and more";
    let v = extract_structured_output(text).unwrap();
    assert_eq!(v["name"], json!("x"));
    assert_eq!(v["nested"]["k"], json!(1));
}

#[test]
fn ignores_arrays_and_scalars() {
    assert!(extract_structured_output("[1,2,3]").is_none());
    assert!(extract_structured_output("just plain text").is_none());
}

#[test]
fn extracts_object_with_brace_inside_string() {
    // 字符串内的 `}` / `{` 不参与深度计数（P1-1 提取加固）。
    let text = r#"prefix {"text": "a}b{c", "n": 1} suffix"#;
    let v = extract_structured_output(text).unwrap();
    assert_eq!(v["n"], json!(1));
    assert_eq!(v["text"], json!("a}b{c"));
}

#[test]
fn extracts_object_with_escaped_quote_before_brace() {
    // `\"` 不结束字符串：其后（仍在字符串内）的 `}` 不计深度。
    let text = r#"{"q": "say \"}\"", "k": 2}"#;
    let v = extract_structured_output(text).unwrap();
    assert_eq!(v["k"], json!(2));
    assert_eq!(v["q"], json!("say \"}\""));
}

// ---- TaskRegistry ---------------------------------------------------

#[tokio::test]
async fn task_registry_lifecycle() {
    let registry = Arc::new(TaskRegistry::new());
    let (id, handle) = registry.register("worker");
    assert_eq!(registry.get(&id).unwrap().status, TaskStatus::Running);
    registry.complete(&id);
    assert_eq!(registry.get(&id).unwrap().status, TaskStatus::Completed);
    // 取消信号：先订阅再触发。
    let mut rx = handle.cancelled();
    handle.cancel();
    assert!(tokio::time::timeout(std::time::Duration::from_millis(200), rx.changed()).await.is_ok());
}

#[tokio::test]
async fn task_registry_cancel_task_signals_running_task() {
    // cancel_task 必须真实发送取消信号（仅改状态字段无法停止运行中的任务）。
    let registry = Arc::new(TaskRegistry::new());
    let (id, handle) = registry.register("worker");
    let mut rx = handle.cancelled();
    registry.cancel_task(&id);
    assert_eq!(registry.get(&id).unwrap().status, TaskStatus::Cancelled);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), rx.changed())
            .await
            .is_ok(),
        "cancel_task should send the cancellation signal via the watch channel"
    );
}

#[tokio::test]
async fn task_registry_cancel_all_signals_running_tasks_only() {
    let registry = Arc::new(TaskRegistry::new());
    let (running_id, running_handle) = registry.register("worker");
    let (done_id, done_handle) = registry.register("worker");
    registry.complete(&done_id);
    let mut running_rx = running_handle.cancelled();
    let mut done_rx = done_handle.cancelled();
    registry.cancel_all();
    assert_eq!(registry.get(&running_id).unwrap().status, TaskStatus::Cancelled);
    // 已完成的任务保持 Completed，不被覆盖。
    assert_eq!(registry.get(&done_id).unwrap().status, TaskStatus::Completed);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), running_rx.changed())
            .await
            .is_ok(),
        "cancel_all should signal running tasks"
    );
    // 已完成任务不再持有句柄，其旧 receiver 不应再被触发（终态不重复取消）。
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), done_rx.changed())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn task_registry_done_watch_wakes_on_terminal_transition() {
    // 完成通知（P1-3）：终态转移瞬间唤醒订阅者；先订阅后触发。
    let registry = Arc::new(TaskRegistry::new());
    let (id, _handle) = registry.register("worker");
    let mut done = registry.done_watch(&id).expect("done watch");
    registry.fail(&id, "boom".into());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), done.changed()).await.is_ok(),
        "fail should wake done_watch subscribers"
    );
    assert_eq!(registry.get(&id).unwrap().status, TaskStatus::Failed);

    // 取消同样唤醒；迟到的订阅者（send 已发生）无需等待——首查状态即得终态。
    let (id2, _handle2) = registry.register("worker");
    registry.cancel_task(&id2);
    let done2 = registry.done_watch(&id2).expect("done watch after cancel");
    assert_eq!(registry.get(&id2).unwrap().status, TaskStatus::Cancelled);
    drop(done2);

    // 不存在的任务返回 None。
    assert!(registry.done_watch("nope").is_none());
}

// ---- AgentCatalog（智能体定义） --------------------------------------

#[test]
fn catalog_registers_and_overrides_by_type() {
    let mut catalog = AgentCatalog::new();
    catalog.register_all(builtin_agents());
    assert_eq!(catalog.list().len(), 6);
    let general = catalog.get("general-purpose").unwrap();
    assert!(general.allows("ReadFile"));
    let explore = catalog.get("explore").unwrap();
    assert!(!explore.allows("WriteFile"));
    // worker 全量工具（可写）。
    let worker = catalog.get("worker").unwrap();
    assert!(worker.allows("WriteFile"));
    // 领域专用智能体：computer-use / builtin-browser（提示词+工具集+轮数预算）。
    let computer = catalog.get("computer-use").unwrap();
    assert!(
        computer.allows("computer")
            && computer.allows("ListApps")
            && computer.allows("UiSnapshot")
            && computer.allows("UiAction")
            && computer.allows("TodoWrite")
    );
    assert!(!computer.allows("WriteFile"));
    assert_eq!(computer.max_turns, Some(60));
    let browser = catalog.get("builtin-browser").unwrap();
    assert!(browser.allows("BuiltinBrowserOpen") && browser.allows("BuiltinBrowserExec"));
    assert!(!browser.allows("WriteFile"));
    assert_eq!(browser.max_turns, Some(30));

    // 覆盖：同类型后注册者生效。
    let mut override_def = general.clone();
    override_def.source = AgentSource::User;
    override_def.tools = Some(vec!["ReadFile".into()]);
    catalog.register(override_def);
    let after = catalog.get("general-purpose").unwrap();
    assert_eq!(after.source, AgentSource::User);
    assert!(!after.allows("PowerShell"));
    assert!(!after.allows("Bash"));
}

// ---- Markdown 智能体加载器 ----------

#[test]
fn parses_agent_markdown_frontmatter_and_body() {
    let md = "\
---
name: code-review
description: Review code for bugs.
tools: ReadFile, Grep
disallowedTools: WriteFile, EditFile
model: inherit
permissionMode: plan
maxTurns: 20
---
You are a code-review agent. Be thorough.
";
    let def = parse_agent_markdown(md, AgentSource::Project).unwrap().unwrap();
    assert_eq!(def.agent_type, "code-review");
    assert_eq!(def.when_to_use, "Review code for bugs.");
    assert!(def.system_prompt.contains("code-review agent"));
    assert_eq!(def.tools.as_ref().unwrap(), &vec!["ReadFile".to_string(), "Grep".to_string()]);
    assert_eq!(def.disallowed_tools.as_ref().unwrap().len(), 2);
    assert!(def.model.is_none()); // "inherit" → None
    assert_eq!(def.permission_mode.as_deref(), Some("plan"));
    assert_eq!(def.max_turns, Some(20));
    assert_eq!(def.source, AgentSource::Project);
}

#[test]
fn skips_non_agent_markdown() {
    let md = "# Just a reference doc\nNo frontmatter name here.";
    assert!(parse_agent_markdown(md, AgentSource::Project).unwrap().is_none());
}

#[test]
fn load_agents_from_dir_reads_md_files() {
    let tmp = std::env::temp_dir().join(format!("ava_agents_dir_{}", std::process::id()));
    let dir = tmp.join(".ava").join("agents");
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(
        dir.join("reviewer.md"),
        "---\nname: reviewer\ndescription: Reviews PRs.\n---\nYou review.\n",
    )
    .unwrap();
    // 非 .md 文件应被忽略。
    std::fs::write(dir.join("notes.txt"), "not an agent").unwrap();
    // 无 name 的 .md 应被跳过。
    std::fs::write(dir.join("doc.md"), "# Docs").unwrap();

    let (defs, _failed) = load_agents_from_dir(&dir, AgentSource::Project);
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].agent_type, "reviewer");
    assert_eq!(defs[0].source, AgentSource::Project);
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---- JSON 智能体加载器 ---------

#[test]
fn parses_agents_json_map_form() {
    let json = r#"{
        "architect": {
            "description": "Designs system architecture.",
            "prompt": "You are an architect. Design clean, modular systems.",
            "tools": ["ReadFile", "Grep"],
            "disallowedTools": ["WriteFile"],
            "permissionMode": "plan",
            "maxTurns": 25,
            "model": "inherit"
        }
    }"#;
    let defs = parse_agents_json(json, AgentSource::User).unwrap();
    assert_eq!(defs.len(), 1);
    let a = &defs[0];
    assert_eq!(a.agent_type, "architect");
    assert!(a.system_prompt.contains("architect"));
    assert_eq!(a.tools.as_ref().unwrap().len(), 2);
    assert_eq!(a.permission_mode.as_deref(), Some("plan"));
    assert_eq!(a.max_turns, Some(25));
    assert!(a.model.is_none()); // inherit → None
    assert_eq!(a.source, AgentSource::User);
}

#[test]
fn parses_agents_json_array_form() {
    let json = r#"[
        { "agent_type": "a", "when_to_use": "task A", "system_prompt": "do A", "background": true },
        { "agent_type": "b", "when_to_use": "task B", "system_prompt": "do B" }
    ]"#;
    let defs = parse_agents_json(json, AgentSource::Project).unwrap();
    assert_eq!(defs.len(), 2);
    assert_eq!(defs[0].agent_type, "a");
    assert!(defs[0].background);
    assert_eq!(defs[1].agent_type, "b");
}

// ---- 确定性身份 ------------------------------------------------------

#[test]
fn deterministic_agent_id() {
    assert_eq!(format_agent_id("researcher", "my-project"), "researcher@my-project");
    let (name, team) = ava_harness::agents::parse_agent_id("researcher@my-project").unwrap();
    assert_eq!(name, "researcher");
    assert_eq!(team, "my-project");
    assert!(ava_harness::agents::parse_agent_id("no-at-sign").is_none());
}

// ---- AgentRegistry（智能体注册中心） ----------------------------------

#[tokio::test]
async fn agent_registry_lifecycle() {
    let registry = Arc::new(AgentRegistry::new());
    let id = format_agent_id("researcher", "proj");
    let handle = registry.register(&id, "general-purpose", Some("proj".into()), None);
    registry.set_status(&id, AgentStatus::Running, None);
    assert_eq!(registry.get(&id).unwrap().status, AgentStatus::Running);
    assert!(registry.is_teammate(&id));
    assert_eq!(registry.teammates_of("proj").len(), 1);
    // 取消信号。
    let mut rx = handle.cancelled();
    registry.cancel(&id);
    assert!(tokio::time::timeout(std::time::Duration::from_millis(200), rx.changed()).await.is_ok());
    assert_eq!(registry.get(&id).unwrap().status, AgentStatus::Cancelled);
}

// ---- MessageBus（消息总线） ------------------------------------------

#[test]
fn message_bus_send_poll_resolve() {
    let bus = MessageBus::new();
    let id = bus.send("main", ava_harness::agents::InboxKind::Question, "researcher", "确认", "请确认方案");
    assert!(bus.has_pending("main"));
    let items = bus.poll("main");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].from, "researcher");
    // 解析：resolve 标记 resolution，之后不再视为 pending。
    assert!(bus.resolve(&id, "allow"));
    assert!(!bus.has_pending("main"));
    assert!(bus.poll("main").is_empty());
}

#[test]
fn message_bus_routing() {
    let bus = MessageBus::new();
    assert_eq!(bus.route_for(None, None), "default");
    bus.set_persona_default("cowork", "cowork-inbox");
    assert_eq!(bus.route_for(None, Some("cowork")), "cowork-inbox");
    bus.set_session_override("s1", "custom");
    assert_eq!(bus.route_for(Some("s1"), Some("cowork")), "custom");
}

// ---- 多智能体工具（teammate / TeamStatus / send_message / inbox） ----

struct FakeHost {
    reply: String,
}

impl SubAgentHost for FakeHost {
    fn run<'a>(&'a self, _prompt: &'a str, _opts: SubAgentOptions, _on_progress: Option<ava_harness::agents::SubAgentProgressFn>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        Box::pin(async {
            Ok(SubAgentResult {
                kind: "ok".into(),
                agent_id: Some("agent-1".into()),
                output: self.reply.clone(),
                structured: None,
                model: Some("mock".into()),
                token_count: 10,
                tool_count: 1,
                input_tokens: 6,
                output_tokens: 4,
                cost_usd: 0.0,
                worktree_path: None,
            })
        })
    }
}

#[tokio::test]
async fn multi_agent_tools_work() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "team ok".into() });
    let agent_registry = Arc::new(AgentRegistry::new());
    let bus = Arc::new(MessageBus::new());
    let tools = multi_agent_tools(host, agent_registry.clone(), bus.clone(), "proj", "main");

    // send_message + inbox
    let send = tools.iter().find(|t| t.definition().name == "SendMessage").unwrap();
    let r = run(send, json!({ "to": "main", "title": "hi", "body": "hello" })).await.unwrap();
    assert!(r["message_id"].is_string());
    let inbox = tools.iter().find(|t| t.definition().name == "Inbox").unwrap();
    let polled = run(inbox, json!({})).await.unwrap();
    assert_eq!(polled["messages"].as_array().unwrap().len(), 1);

    // teammate 派生队友
    let teammate = tools.iter().find(|t| t.definition().name == "Teammate").unwrap();
    let r = run(teammate, json!({ "name": "researcher", "prompt": "research x" })).await.unwrap();
    let agent_id = r["agent_id"].as_str().unwrap().to_string();
    assert_eq!(agent_id, "researcher@proj");
    // 等待队友完成首轮（常驻多轮：跑完进入 Idle，而非 Done）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if agent_registry.get(&agent_id).map(|a| a.status == AgentStatus::Idle).unwrap_or(false) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(agent_registry.get(&agent_id).unwrap().status, AgentStatus::Idle);
}

#[tokio::test]
async fn cancel_with_guard_protects_root_and_self() {
    let registry = Arc::new(AgentRegistry::new());
    registry.set_root_agent("main");
    let id = format_agent_id("researcher", "proj");
    registry.register(&id, "general-purpose", Some("proj".into()), None);
    registry.set_status(&id, AgentStatus::Running, None);

    // 不能取消 root。
    let err = registry.cancel_with_guard("main", "main").unwrap_err();
    assert!(err.contains("root"));
    // 不能取消自己。
    let err = registry.cancel_with_guard(&id, &id).unwrap_err();
    assert!(err.contains("cannot cancel yourself"));
    // 合法取消：返回 previous_status（Running）。
    let prev = registry.cancel_with_guard(&id, "main").unwrap();
    assert_eq!(prev, Some(AgentStatus::Running));
    assert_eq!(registry.get(&id).unwrap().status, AgentStatus::Cancelled);
    // 目标不存在视为已结束（返回 None，非错误）。
    assert_eq!(registry.cancel_with_guard("ghost", "main").unwrap(), None);
}

#[tokio::test]
async fn teammate_constant_loop_reacts_to_inbox_message() {
    // 带 run 计数的宿主：验证常驻循环在收到消息后确实再次执行（run 次数从 1 → 2）。
    struct CountingHost(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl SubAgentHost for CountingHost {
        fn run<'a>(&'a self, _prompt: &'a str, _opts: SubAgentOptions, _on_progress: Option<ava_harness::agents::SubAgentProgressFn>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
            let count = Arc::clone(&self.0);
            Box::pin(async move {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(SubAgentResult {
                    kind: "ok".into(),
                    agent_id: Some("agent-1".into()),
                    output: "ok".into(),
                    structured: None,
                    model: Some("mock".into()),
                    token_count: 10,
                    tool_count: 1,
                    input_tokens: 6,
                    output_tokens: 4,
                    cost_usd: 0.0,
                    worktree_path: None,
                })
            })
        }
    }

    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let host: Arc<dyn SubAgentHost> = Arc::new(CountingHost(Arc::clone(&runs)));
    let agent_registry = Arc::new(AgentRegistry::new());
    let bus = Arc::new(MessageBus::new());
    let tools = multi_agent_tools(host, agent_registry.clone(), bus.clone(), "proj", "main");

    let teammate = tools.iter().find(|t| t.definition().name == "Teammate").unwrap();
    let r = run(teammate, json!({ "name": "alpha2", "prompt": "try duplicate" })).await.unwrap();
    let agent_id = r["agent_id"].as_str().unwrap().to_string();

    // 等待首轮完成进入 Idle（run 次数至少 1）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline && runs.load(std::sync::atomic::Ordering::SeqCst) < 1 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(agent_registry.get(&agent_id).unwrap().status, AgentStatus::Idle);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);

    // 常驻多轮：向队友 inbox 发送消息，触发新 turn（run 次数 1 → 2）。
    let send = tools.iter().find(|t| t.definition().name == "SendMessage").unwrap();
    run(send, json!({ "to": agent_id, "title": "followup", "body": "do more" })).await.unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline && runs.load(std::sync::atomic::Ordering::SeqCst) < 2 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2, "teammate should run a new turn after a follow-up message");
    assert_eq!(agent_registry.get(&agent_id).unwrap().status, AgentStatus::Idle);

    // 消费即 resolve：消息已处理后不再是 pending。向无关邮箱发消息触发全局活动总线，
    // 队友被唤醒但本邮箱无未读 → 应继续等待而非重跑旧 prompt（run 次数保持 2）。
    run(send, json!({ "to": "stranger", "title": "noise", "body": "not for you" })).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        runs.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "unrelated inbox activity must not trigger a replay turn"
    );
    assert!(!bus.has_pending(&agent_id), "consumed messages must be resolved");
}

#[tokio::test]
async fn teammate_rejects_duplicate_active_name() {
    // 重名且活跃（Running/Idle）的确定性身份必须拒绝，避免覆盖注册表条目
    // 导致旧常驻循环变僵尸；终态（Cancelled/Failed/Done）允许重名重建。
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "ok".into() });
    let agent_registry = Arc::new(AgentRegistry::new());
    let bus = Arc::new(MessageBus::new());
    let tools = multi_agent_tools(host, agent_registry.clone(), bus, "proj", "main");
    let teammate = tools.iter().find(|t| t.definition().name == "Teammate").unwrap();

    // 首次派生成功，等待进入 Idle（活跃）。
    run(teammate, json!({ "name": "researcher", "prompt": "initial" })).await.unwrap();
    let agent_id = "researcher@proj";
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if agent_registry.get(agent_id).map(|a| a.status == AgentStatus::Idle).unwrap_or(false) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(agent_registry.get(agent_id).unwrap().status, AgentStatus::Idle);

    // 重名且活跃：拒绝。
    let err = run(teammate, json!({ "name": "researcher", "prompt": "again" })).await.unwrap_err();
    assert!(err.contains("already exists"), "{err}");

    // 取消（终态）后允许重名重建。
    agent_registry.cancel(agent_id);
    let r = run(teammate, json!({ "name": "researcher", "prompt": "rebuild" })).await.unwrap();
    assert_eq!(r["agent_id"], json!("researcher@proj"));
}