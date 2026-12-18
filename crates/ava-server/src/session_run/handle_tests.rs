#![allow(deprecated)]
//! `handle` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ApprovalOutcome;
use ava_providers::{ToolCall, ToolDefinition};

use super::*;
use crate::assembly::ToolSource;
use crate::sessions::{ApprovalTier, SessionModeState};
use serial_test::serial;

struct StubApprover;

#[async_trait::async_trait]
impl Approver for StubApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        ApprovalOutcome::Deny
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        false
    }
}

/// 最小 AgentTool 桩（G7 API 断言用，不执行）。
struct StubTool(&'static str);

impl AgentTool for StubTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0.to_string(),
            description: None,
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> futures_util::future::BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        Box::pin(async { Ok(AgentToolResult::text("")) })
    }
}

fn stub_handle(tag: &str) -> SessionRunHandle {
    let ws = std::env::temp_dir().join(format!("ava_handle_{tag}_ws_{}", std::process::id()));
    let data_dir =
        std::env::temp_dir().join(format!("ava_handle_{tag}_data_{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let store = ava_harness::transcript::SessionStore::new(&data_dir, &ws).unwrap();
    let mode_state = Arc::new(SessionModeState::new(ApprovalTier::Auto));
    SessionRunHandle {
        deps: AssemblyDeps {
            data_dir: data_dir.clone(),
            partition: Arc::new(ava_harness::transcript::UserPartition::public(&data_dir)),
            router: Arc::new(std::sync::Mutex::new(
                crate::providers::router::ProviderRouter::new(),
            )),
            default_model: "prov-t:model-t".into(),
            mcp: Arc::new(crate::mcp::McpManager::new(&ws, false)),
            plugins: Arc::new(crate::plugins::PluginManager::new(&data_dir, &ws)),
            extra_tools: Vec::new(),
            creative: None,
            workflow: None,
            orchestration: None,
            comfy: None,
            tts: None,
            subagent_limits: Default::default(),
            completion_delivery: None,
        },
        workspace_path: ws,
        session_id: format!("handle-{tag}"),
        agent_name: Mutex::new(None),
        steering: None,
        permissions: SessionPermissionEngine {
            state: Arc::clone(&mode_state),
        },
        approver: Arc::new(StubApprover),
        hooks: None,
        interactive: None,
        skill: None,
        skill_search: None,
        subagent: None,
        scope: AssemblyScope::Session,
        reminder_bus: Arc::new(ava_harness::ReminderBus::empty()),
        runtime_context: None,
        swarm_mode: Arc::new(Mutex::new(false)),
        transcript: Arc::new(Mutex::new(store.session(false).unwrap())),
        projection: Arc::new(Mutex::new(
            crate::session_projection::SessionProjectionDriver::new(Default::default()),
        )),
        compaction: None,
        active: Mutex::new(None),
        run_cancel: Arc::new(Mutex::new(CancellationToken::new())),
        pending_meta: Mutex::new(Vec::new()),
        agent_prompt: Mutex::new(None),
        approval_metadata: Arc::new(std::sync::Mutex::new(HashMap::new())),
        goal: None,
        turn_source: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
        todo_store_path: None,
        active_tools: Mutex::new(None),
        registry: Mutex::new(None),
        turn_overrides: Mutex::new(None),
        prompt_anchor: Mutex::new(None),
        pending_force: Mutex::new(None),
        force_pull_up: std::sync::OnceLock::new(),
        session_wiring: std::sync::OnceLock::new(),
        session_approval: std::sync::OnceLock::new(),
        escalation_emit: Arc::new(std::sync::OnceLock::new()),
        auto_review: None,
        cua_targets: None,
    }
}

fn stub_registry() -> ToolRegistry {
    let mut registry = ToolRegistry::default();
    registry.register(Arc::new(StubTool("ReadFile")), ToolSource::Builtin);
    registry.register(Arc::new(StubTool("Echo")), ToolSource::Extra);
    registry
}

#[test]
#[serial]
fn active_tools_api_ignores_unknown_and_persists_selection() {
    let handle = stub_handle("api");
    // 注册表未装配：all_tools / active_tool_names 均空。
    assert!(handle.all_tools().is_empty());
    assert!(handle.active_tool_names().is_empty());

    // 按名切换：未装配注册表时返回原始选集（装配时再过滤）。
    handle.set_active_tools(vec!["ReadFile".into(), "Ghost".into()]);
    assert_eq!(
        handle.active_tool_names(),
        vec!["ReadFile".to_string(), "Ghost".to_string()]
    );

    // 注册表快照注入后：未知名剔除，按注册表序返回有效集。
    *handle
        .registry
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(stub_registry()));
    assert_eq!(handle.active_tool_names(), vec!["ReadFile".to_string()]);

    // all_tools：全量注册面（不受激活集约束）。
    let infos = handle.all_tools();
    assert_eq!(
        infos.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
        vec!["ReadFile", "Echo"]
    );

    // 空选集 = 清空工具面（pi 同语义）。
    handle.set_active_tools(Vec::new());
    assert!(handle.active_tool_names().is_empty());
}
