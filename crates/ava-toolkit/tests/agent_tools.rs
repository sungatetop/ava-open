//! ava-toolkit Agent 工具测试：SpawnAgent / worker（从 ava-agents 迁移）。
//!
//! 用假 `SubAgentHost` 驱动工具，验证子 Agent 编排工具的 schema 与执行结果。

use std::sync::Arc;

use ava_harness::agents::{AgentRegistry, SubAgentHost, SubAgentOptions, SubAgentResult, TaskRegistry, TaskStatus};
use ava_harness::tool::AgentTool;
use ava_toolkit::agent_tools;
use serde_json::json;

/// 原生工具直接执行（无取消、无进度消费），取 `details`。
async fn run(
    tool: &dyn AgentTool,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let call =
        ava_providers::ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, &tokio_util::sync::CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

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
                cost_usd: 0.05,
                worktree_path: None,
            })
        })
    }
}

#[tokio::test]
async fn spawn_agent_single_delegation() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "sub result".into() });
    let tools = agent_tools(host, Arc::new(TaskRegistry::new()), Arc::new(AgentRegistry::new()), "main");
    let spawn = tools.iter().find(|t| t.definition().name == "SpawnAgent").unwrap();
    let result =
        run(spawn.as_ref(), json!({ "prompt": "do something" })).await.unwrap();
    // 顶层单任务信封（与 DelegateToExpert 同构）：output / agentId / usage 字段。
    assert_eq!(result["output"], json!("sub result"));
    assert_eq!(result["agentId"], json!("agent-1"));
    // 用量回传（P1-2）：信封携带 inputTokens/outputTokens/costUsd。
    assert_eq!(result["inputTokens"], json!(6));
    assert_eq!(result["outputTokens"], json!(4));
    assert_eq!(result["costUsd"], json!(0.05));
}

/// 捕获宿主收到的取消令牌（验证工具层随 opts 转发父 run 令牌）。
struct CapturingHost {
    cancel: std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>,
}

impl SubAgentHost for CapturingHost {
    fn run<'a>(&'a self, _prompt: &'a str, opts: SubAgentOptions, _on_progress: Option<ava_harness::agents::SubAgentProgressFn>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        *self.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = opts.cancel;
        Box::pin(std::future::ready(Ok(SubAgentResult {
            kind: "ok".into(),
            agent_id: Some("agent-1".into()),
            output: "done".into(),
            structured: None,
            model: Some("mock".into()),
            token_count: 0,
            tool_count: 0,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            worktree_path: None,
        })))
    }
}

#[tokio::test]
async fn spawn_agent_forwards_parent_cancel_token_to_host() {
    let host_impl = Arc::new(CapturingHost { cancel: std::sync::Mutex::new(None) });
    let tools = agent_tools(
        Arc::clone(&host_impl) as Arc<dyn SubAgentHost>,
        Arc::new(TaskRegistry::new()),
        Arc::new(AgentRegistry::new()),
        "main",
    );
    let spawn = tools.iter().find(|t| t.definition().name == "SpawnAgent").unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let result =
        run_with_token(spawn.as_ref(), json!({ "prompt": "do something" }), &cancel).await.unwrap();
    // 父 run 令牌随 opts 下发宿主：会话停止 → 宿主 child_token 级联中止子 run。
    let captured = captured_token(&host_impl).expect("host receives parent cancel token");
    assert!(!captured.is_cancelled());
    cancel.cancel();
    assert!(captured.is_cancelled());
    assert_eq!(result["output"], json!("done"));
}

#[tokio::test]
async fn worker_forwards_parent_cancel_token_to_host() {
    let host_impl = Arc::new(CapturingHost { cancel: std::sync::Mutex::new(None) });
    let registry = Arc::new(TaskRegistry::new());
    let tools = agent_tools(
        Arc::clone(&host_impl) as Arc<dyn SubAgentHost>,
        Arc::clone(&registry),
        Arc::new(AgentRegistry::new()),
        "main",
    );
    let worker = tools.iter().find(|t| t.definition().name == "Worker").unwrap();
    let result = run(worker.as_ref(), json!({ "prompt": "background work" })).await.unwrap();
    let task_id = result["task_id"].as_str().unwrap().to_string();
    // 后台 spawn 的 run_simple 已执行后检查捕获（终态转移即完成）。
    let mut done = registry.done_watch(&task_id).expect("done watch");
    tokio::time::timeout(std::time::Duration::from_secs(2), done.changed())
        .await
        .expect("worker completes within 2s")
        .expect("done watch alive");
    let captured = captured_token(&host_impl).expect("host receives parent cancel token");
    assert!(!captured.is_cancelled());
}

/// 捕获宿主记录的取消令牌。
fn captured_token(host: &CapturingHost) -> Option<tokio_util::sync::CancellationToken> {
    host.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// 原生工具携带自定义取消令牌执行（无进度消费），取 `details`。
async fn run_with_token(
    tool: &dyn AgentTool,
    arguments: serde_json::Value,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<serde_json::Value, String> {
    let call =
        ava_providers::ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, cancel, Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

struct FailingHost;

impl SubAgentHost for FailingHost {
    fn run<'a>(&'a self, _prompt: &'a str, _opts: SubAgentOptions, _on_progress: Option<ava_harness::agents::SubAgentProgressFn>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        Box::pin(async { Err("sub agent exploded".into()) })
    }
}

/// 委派生命周期纪律注入（G7）：SpawnAgent / Worker 须提供 snippet 与 guidelines，
/// 覆盖「发起（同批并行）→ 等待（不轮询）→ 收口（收齐再答）」三段，避免主智能体
/// 因缺纪律而倾向自己扛完全程。
#[test]
fn delegation_tools_contribute_prompt_discipline() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: String::new() });
    let tools = agent_tools(host, Arc::new(TaskRegistry::new()), Arc::new(AgentRegistry::new()), "main");
    let find = |name: &str| tools.iter().find(|t| t.definition().name == name).unwrap();

    let spawn = find("SpawnAgent");
    assert!(spawn.prompt_snippet().is_some_and(|s| s.contains("sub-agent")));
    let spawn_text = spawn.prompt_guidelines().join("\n");
    assert!(spawn_text.contains("same-batch calls run"));
    assert!(spawn_text.contains("end your turn instead of sleeping"));
    assert!(spawn_text.contains("Collect every result required"));
    assert!(spawn_text.contains("keep their write scopes disjoint"));

    let worker = find("Worker");
    assert!(worker.prompt_snippet().is_some_and(|s| s.contains("auto-delivered")));
    let worker_text = worker.prompt_guidelines().join("\n");
    assert!(worker_text.contains("auto-delivered to your next"));
    assert!(worker_text.contains("do not poll TaskStatus"));
}

#[tokio::test]
async fn spawn_agent_failure_returns_error() {
    // 单次调用只派发一个子 Agent；子 Agent 失败时整次调用报错（不再有 null 占位）。
    let host: Arc<dyn SubAgentHost> = Arc::new(FailingHost);
    let tools = agent_tools(host, Arc::new(TaskRegistry::new()), Arc::new(AgentRegistry::new()), "main");
    let spawn = tools.iter().find(|t| t.definition().name == "SpawnAgent").unwrap();
    let err = run(spawn.as_ref(), json!({ "prompt": "do something" })).await.unwrap_err();
    assert_eq!(err, "sub agent exploded");
}

#[tokio::test]
async fn worker_launches_background_and_completes() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "bg done".into() });
    let registry = Arc::new(TaskRegistry::new());
    let tools = agent_tools(host, Arc::clone(&registry), Arc::new(AgentRegistry::new()), "main");
    let worker = tools.iter().find(|t| t.definition().name == "Worker").unwrap();
    let result = run(worker.as_ref(), json!({ "prompt": "background work" })).await.unwrap();
    let task_id = result["task_id"].as_str().unwrap().to_string();
    // 完成通知（P1-3）：终态转移瞬间唤醒，不再轮询。
    let mut done = registry.done_watch(&task_id).expect("done watch");
    tokio::time::timeout(std::time::Duration::from_secs(2), done.changed())
        .await
        .expect("worker completes within 2s")
        .expect("done watch alive");
    assert_eq!(registry.get(&task_id).unwrap().status, TaskStatus::Completed);
    // 完成时保存子 Agent 输出。
    assert_eq!(registry.get(&task_id).unwrap().output.as_deref(), Some("bg done"));
}

#[tokio::test]
async fn task_status_blocks_until_completion_and_returns_output() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "bg done".into() });
    let registry = Arc::new(TaskRegistry::new());
    let tools = agent_tools(host, Arc::clone(&registry), Arc::new(AgentRegistry::new()), "main");
    let worker = tools.iter().find(|t| t.definition().name == "Worker").unwrap();
    let result = run(worker.as_ref(), json!({ "prompt": "background work" })).await.unwrap();
    let task_id = result["task_id"].as_str().unwrap().to_string();

    // 阻塞等待（默认 block=true）应返回最终输出。
    let status = tools
        .iter()
        .find(|t| t.definition().name == "TaskStatus")
        .unwrap();
    let r = run(status.as_ref(), json!({ "task_id": task_id, "timeout": 2000 }))
        .await
        .unwrap();
    assert_eq!(r["status"], json!("completed"));
    assert_eq!(r["output"], json!("bg done"));
    assert_eq!(r["timed_out"], json!(false));
}

#[tokio::test]
async fn task_status_non_blocking_returns_running_then_output() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "bg done".into() });
    let registry = Arc::new(TaskRegistry::new());
    let tools = agent_tools(host, Arc::clone(&registry), Arc::new(AgentRegistry::new()), "main");
    let worker = tools.iter().find(|t| t.definition().name == "Worker").unwrap();
    let result = run(worker.as_ref(), json!({ "prompt": "background work" })).await.unwrap();
    let task_id = result["task_id"].as_str().unwrap().to_string();

    let status = tools
        .iter()
        .find(|t| t.definition().name == "TaskStatus")
        .unwrap();
    // 非阻塞：可能仍在运行，也可能已结束，但不应等待。
    let r = run(status.as_ref(), json!({ "task_id": task_id, "block": false }))
        .await
        .unwrap();
    assert_eq!(r["timed_out"], json!(false));
    assert!(r["status"] == json!("running") || r["status"] == json!("completed"));
}

#[test]
fn spawn_agent_definition_lists_catalog_types_dynamically() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "ok".into() });
    let mut catalog = ava_harness::agents::AgentCatalog::new();
    catalog.register_all(ava_harness::agents::builtin_agents());
    catalog.register(ava_harness::agents::AgentDefinition::new(
        "code-review",
        "Reviews code for bugs and best practices.",
        "You are a code-review agent.",
    ));
    let spawn = ava_toolkit::DelegateTaskTool::new(host)
        .with_catalog(Arc::new(catalog))
        .with_parent_id("main");
    let def = spawn.definition();
    let description = def.description.as_deref().unwrap();

    // 内置 + 自定义类型均出现在描述中（name: when_to_use 清单）。
    assert!(description.contains("`general-purpose`:"));
    assert!(description.contains("`code-review`: Reviews code for bugs and best practices."));

    // 目录非空时 schema 带 enum 约束（未知类型在 schema 层即被拦截；宿主兜底保留），
    // 枚举值覆盖内置 + 自定义类型。
    let subagent_type = &def.input_schema["properties"]["subagentType"];
    assert_eq!(subagent_type["type"], json!("string"));
    let enum_values = subagent_type["enum"].as_array().expect("enum should exist");
    assert!(enum_values.contains(&json!("general-purpose")));
    assert!(enum_values.contains(&json!("code-review")));
    assert_eq!(enum_values.len(), 7); // 6 内置 + code-review
}

#[test]
fn spawn_agent_definition_without_catalog_omits_type_list() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "ok".into() });
    let def = ava_toolkit::DelegateTaskTool::new(host).definition();
    let description = def.description.as_deref().unwrap();
    assert!(!description.contains("Available types"));
    let subagent_type = &def.input_schema["properties"]["subagentType"];
    assert!(subagent_type.get("enum").is_none());
}

/// 捕获宿主收到的完整 opts（验证工具层参数透传）。
struct OptsCapturingHost {
    opts: std::sync::Mutex<Option<SubAgentOptions>>,
}

impl SubAgentHost for OptsCapturingHost {
    fn run<'a>(&'a self, _prompt: &'a str, opts: SubAgentOptions, _on_progress: Option<ava_harness::agents::SubAgentProgressFn>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        *self.opts.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(opts);
        Box::pin(std::future::ready(Ok(SubAgentResult {
            kind: "ok".into(),
            agent_id: Some("agent-1".into()),
            output: "done".into(),
            structured: None,
            model: Some("mock".into()),
            token_count: 0,
            tool_count: 0,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            worktree_path: None,
        })))
    }
}

/// resume 参数透传（R2.6）：SpawnAgent schema 暴露 resume_history / agent_key，
/// worker（swarm 场景）不暴露，保持任务隔离语义。
#[test]
fn spawn_agent_exposes_resume_params_and_worker_does_not() {
    let host: Arc<dyn SubAgentHost> = Arc::new(FakeHost { reply: "ok".into() });
    let tools = agent_tools(host, Arc::new(TaskRegistry::new()), Arc::new(AgentRegistry::new()), "main");
    let spawn = tools.iter().find(|t| t.definition().name == "SpawnAgent").unwrap();
    let props = &spawn.definition().input_schema["properties"];
    assert_eq!(props["resume_history"]["type"], json!("boolean"));
    assert_eq!(props["agent_key"]["type"], json!("string"));

    let worker = tools.iter().find(|t| t.definition().name == "Worker").unwrap();
    let worker_props = &worker.definition().input_schema["properties"];
    assert!(worker_props.get("resume_history").is_none());
    assert!(worker_props.get("agent_key").is_none());
}

/// resume 参数经 opts 透传宿主（R2.6）。
#[tokio::test]
async fn spawn_agent_forwards_resume_options_to_host() {
    let host_impl = Arc::new(OptsCapturingHost { opts: std::sync::Mutex::new(None) });
    let tools = agent_tools(
        Arc::clone(&host_impl) as Arc<dyn SubAgentHost>,
        Arc::new(TaskRegistry::new()),
        Arc::new(AgentRegistry::new()),
        "main",
    );
    let spawn = tools.iter().find(|t| t.definition().name == "SpawnAgent").unwrap();
    run(
        spawn.as_ref(),
        json!({ "prompt": "similar follow-up", "resume_history": true, "agent_key": "rust-expert" }),
    )
    .await
    .unwrap();
    let opts = host_impl
        .opts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .expect("opts captured");
    assert!(opts.resume_history);
    assert_eq!(opts.agent_key.as_deref(), Some("rust-expert"));
}

/// 专家存储桩：按 agent_type 返回固定专家。
struct FakeExpertStore;

impl ava_toolkit::agents::ExpertAgentStore for FakeExpertStore {
    fn list(&self, _source: Option<ava_toolkit::agents::ExpertSource>) -> Vec<ava_toolkit::agents::ExpertDef> {
        Vec::new()
    }
    fn get(&self, agent_type: &str) -> Option<ava_toolkit::agents::ExpertDef> {
        Some(ava_toolkit::agents::ExpertDef {
            id: "e1".into(),
            agent_type: agent_type.to_string(),
            agent_name: "Rust Expert".into(),
            agent_role: "engineer".into(),
            agent_background: "rust".into(),
            traits: vec![],
            domain: None,
            avatar: None,
            skills: vec![],
            tools: vec![],
            when_to_use: None,
            source: ava_toolkit::agents::ExpertSource::User,
        })
    }
    fn search(&self, _query: &str) -> Vec<ava_toolkit::agents::ExpertDef> {
        Vec::new()
    }
    fn create(&self, _input: ava_toolkit::agents::ExpertInput) -> Result<ava_toolkit::agents::ExpertDef, String> {
        Err("not implemented".into())
    }
}

/// DelegateToExpert 暴露 resume 参数（R2.6），且身份键缺省取专家 agent_type
/// （非 "worker"），不同专家各享独立命名空间（R2.2）。
#[tokio::test]
async fn delegate_to_expert_exposes_resume_params_and_defaults_key() {
    let host_impl = Arc::new(OptsCapturingHost { opts: std::sync::Mutex::new(None) });
    let tools = ava_toolkit::expert_tools(
        Arc::new(FakeExpertStore),
        Arc::clone(&host_impl) as Arc<dyn SubAgentHost>,
    );
    let expert = tools.iter().find(|t| t.definition().name == "DelegateToExpert").unwrap();
    let props = &expert.definition().input_schema["properties"];
    assert_eq!(props["resume_history"]["type"], json!("boolean"));
    assert_eq!(props["agent_key"]["type"], json!("string"));

    run(
        expert.as_ref(),
        json!({ "agent_type": "rust-expert", "task": "do it", "resume_history": true }),
    )
    .await
    .unwrap();
    let opts = host_impl
        .opts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .expect("opts captured");
    assert!(opts.resume_history);
    assert_eq!(opts.agent_key.as_deref(), Some("rust-expert"));
    // 专家 run 的 agent_type 仍为 worker（工具语义不变），身份由 agent_key 区分。
    assert_eq!(opts.agent_type.as_deref(), Some("worker"));
}