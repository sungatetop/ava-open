//! `tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::assembly::test_support::FakeProvider;
use crate::mcp::McpManager;
use crate::plugins::PluginManager;
use ava_harness::tool::{AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use futures_util::future::BoxFuture;
use serde_json::json;
use serial_test::serial;
use tokio_util::sync::CancellationToken;

/// 每次调用独占的临时目录（并行测试互不冲突，结束清理）。
fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ava_assembly_tools_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// 最小共享工具桩（原生 `AgentTool`，参数回显）。
struct StubExtraTool {
    name: &'static str,
}

impl AgentTool for StubExtraTool {
    fn definition(&self) -> ava_providers::ToolDefinition {
        ava_providers::ToolDefinition {
            name: self.name.to_string(),
            description: Some("test-only extra tool".to_string()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        Box::pin(async move {
            Ok(AgentToolResult {
                content: vec![ava_providers::ContentBlock::Text {
                    text: arguments.to_string(),
                }],
                details: arguments,
                terminate: false,
                added_tool_names: Vec::new(),
            })
        })
    }
}

fn input(ws: &Path, session_id: Option<&str>, scope: AssemblyScope) -> AssemblyInput {
    AssemblyInput {
        workspace_path: ws.to_path_buf(),
        session_id: session_id.map(str::to_string),
        model: None,
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: None,
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: crate::assembly::ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    }
}

fn resolved(vision: bool) -> ResolvedProvider {
    ResolvedProvider {
        provider: Arc::new(FakeProvider { vision }),
        provider_name: "fake".into(),
        bare_model: "model-a".into(),
        vision,
        capabilities: None,
    }
}

/// 无共享服务（creative/workflow/orchestration/comfy/tts 默认全 None）的最小依赖。
struct MinimalDeps {
    ws: PathBuf,
    data_dir: PathBuf,
    partition: ava_harness::transcript::UserPartition,
    mcp: McpManager,
    plugins: PluginManager,
    comfy: Option<Arc<crate::comfy_service::ComfyService>>,
    tts: Option<Arc<crate::tts_service::TtsService>>,
}

impl MinimalDeps {
    fn new(tag: &str) -> Self {
        let ws = temp_dir(tag);
        let data_dir = temp_dir(&format!("{tag}_data"));
        let partition = ava_harness::transcript::UserPartition::public(&data_dir);
        Self {
            mcp: McpManager::new(&ws, false),
            plugins: PluginManager::new(&data_dir, &ws),
            ws,
            data_dir,
            partition,
            comfy: None,
            tts: None,
        }
    }

    fn deps<'a>(&'a self, extra_tools: &'a [Arc<dyn AgentTool>]) -> ToolDeps<'a> {
        ToolDeps {
            default_model: "prov-a:model-a",
            data_dir: &self.data_dir,
            partition: &self.partition,
            mcp: &self.mcp,
            plugins: &self.plugins,
            extra_tools,
            creative: &None,
            workflow: &None,
            orchestration: &None,
            comfy: &self.comfy,
            tts: &self.tts,
        }
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.ws);
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

/// 注册表全集工具名（插入序；测试不做门控）。
fn all_names(registry: &ToolRegistry) -> Vec<String> {
    names_of(&registry.resolve_active(None, None, &std::collections::HashSet::new()))
}

fn names_of(tools: &[Arc<dyn ava_harness::tool::AgentTool>]) -> Vec<String> {
    tools.iter().map(|t| t.definition().name).collect()
}

#[tokio::test]
#[serial]
async fn collects_builtin_and_extra_without_vision() {
    let rig = MinimalDeps::new("main");
    let extra: Vec<Arc<dyn AgentTool>> = vec![Arc::new(StubExtraTool { name: "StubExtra" })];
    let registry = build_registry(
        &rig.deps(&extra),
        &input(&rig.ws, Some("s1"), AssemblyScope::Session),
        &resolved(false),
        &[],
    )
    .await;
    let names = all_names(&registry);
    // 内置面非空；extra 工具注入；vision=false 无视觉工具。
    assert!(!names.is_empty());
    assert!(names.iter().any(|n| n == "StubExtra"), "names: {names:?}");
    assert!(
        !names.iter().any(|n| n == "AnalyzeImage"),
        "names: {names:?}"
    );
    assert!(!names.iter().any(|n| n == "ViewImage"), "names: {names:?}");
    // 注册表条目携带元数据（含 extra 与内置 shell；shell 工具名按平台
    // 命名：Windows "PowerShell" / 其他 "Bash"，见 RunShell::new）。
    let shell_name = if cfg!(windows) { "PowerShell" } else { "Bash" };
    assert!(registry.get(shell_name).is_some(), "names: {names:?}");
    assert_eq!(
        registry.get("StubExtra").expect("stub").source,
        ToolSource::Extra
    );
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn vision_gates_analyze_and_view_tools() {
    let rig = MinimalDeps::new("vision");
    let registry = build_registry(
        &rig.deps(&[]),
        &input(&rig.ws, None, AssemblyScope::Session),
        &resolved(true),
        &[],
    )
    .await;
    let names = all_names(&registry);
    assert!(
        names.iter().any(|n| n == "AnalyzeImage"),
        "names: {names:?}"
    );
    assert!(names.iter().any(|n| n == "ViewImage"), "names: {names:?}");
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn session_scope_injects_goal_and_production_face() {
    let rig = MinimalDeps::new("session");
    let registry = build_registry(
        &rig.deps(&[]),
        &input(&rig.ws, Some("s1"), AssemblyScope::Session),
        &resolved(false),
        &[],
    )
    .await;
    let names = all_names(&registry);
    // goal 工具 + FetchUrl 恒注入（Session 作用域）。
    assert!(names.iter().any(|n| n == "GetGoal"), "names: {names:?}");
    assert!(names.iter().any(|n| n == "UpdateGoal"), "names: {names:?}");
    assert!(names.iter().any(|n| n == "WebFetch"), "names: {names:?}");
    assert_eq!(
        registry.get("WebFetch").expect("webfetch").source,
        ToolSource::Production
    );
    // workflow/orchestration 服务未装配不注册。
    assert!(
        !names.iter().any(|n| n == "WorkflowRun"),
        "names: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "OrchestrationRun"),
        "names: {names:?}"
    );
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn group_chat_scope_excludes_goal_tools() {
    let rig = MinimalDeps::new("group");
    let registry = build_registry(
        &rig.deps(&[]),
        &input(&rig.ws, Some("s1"), AssemblyScope::GroupChat),
        &resolved(false),
        &[],
    )
    .await;
    let names = all_names(&registry);
    assert!(!names.iter().any(|n| n == "GetGoal"), "names: {names:?}");
    assert!(!names.iter().any(|n| n == "UpdateGoal"), "names: {names:?}");
    assert!(
        !names.iter().any(|n| n == "WorkflowRun"),
        "names: {names:?}"
    );
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn later_source_overwrites_same_name_builtin() {
    let rig = MinimalDeps::new("overwrite");
    // extra 工具与 production 面同名：后注册的 production 覆盖（对齐 pi
    // custom 覆盖 builtin），保持原插入位且不出现重复名。
    let extra: Vec<Arc<dyn AgentTool>> = vec![Arc::new(StubExtraTool { name: "WebFetch" })];
    let registry = build_registry(
        &rig.deps(&extra),
        &input(&rig.ws, Some("s1"), AssemblyScope::Session),
        &resolved(false),
        &[],
    )
    .await;
    let names = all_names(&registry);
    assert_eq!(
        names.iter().filter(|n| *n == "WebFetch").count(),
        1,
        "names: {names:?}"
    );
    assert_eq!(
        registry.get("WebFetch").expect("webfetch").source,
        ToolSource::Production
    );
    rig.cleanup();
}

#[tokio::test]
#[serial]
async fn subagent_registry_includes_web_tools_excludes_session_production() {
    let rig = MinimalDeps::new("subagent");
    let registry = build_subagent_registry(
        &rig.deps(&[]),
        &input(&rig.ws, Some("sub-1"), AssemblyScope::Session),
        &resolved(false),
    )
    .await;
    let names = all_names(&registry);
    // 基础面非空；WebFetch（web 调研面）进子代理注册表（与主装配同条件，
    // spill owner = sidechain id）；会话级生产面（goal/workflow/编排运行）
    // 与 MCP 不进。
    assert!(names.iter().any(|n| n == "WebFetch"), "names: {names:?}");
    assert!(!names.iter().any(|n| n == "GetGoal"), "names: {names:?}");
    assert!(
        !names.iter().any(|n| n == "WorkflowRun"),
        "names: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "OrchestrationRun"),
        "names: {names:?}"
    );
    rig.cleanup();
}

/// 已启用工作流 alpha 的 ComfyService（P3a 子代理放行测试用）。
fn comfy_service(dir: &Path) -> crate::comfy_service::ComfyService {
    let settings = crate::app_settings::AppSettings::new(dir, crate::seat::SeatSlot::new());
    let secrets = Arc::new(std::sync::Mutex::new(
        crate::secrets::SecretStore::new(dir).unwrap(),
    ));
    let service = crate::comfy_service::ComfyService::new(dir, settings, secrets);
    let wf = service.workflows_dir();
    std::fs::create_dir_all(&wf).unwrap();
    std::fs::write(
        wf.join("alpha.json"),
        json!({
            "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "a red apple"}},
            "9": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t", "images": ["2", 0]}}
        })
        .to_string(),
    )
    .unwrap();
    service.set_tool_enabled("alpha", true).unwrap();
    service
}

#[tokio::test]
#[serial]
async fn subagent_registry_includes_enabled_comfy_tools() {
    let mut rig = MinimalDeps::new("subagent_comfy");
    let svc_dir = temp_dir("subagent_comfy_svc");
    let service = comfy_service(&svc_dir);
    service
        .update_connection(&json!({ "enabled": true }))
        .unwrap();
    rig.comfy = Some(Arc::new(service));

    let registry = build_subagent_registry(
        &rig.deps(&[]),
        &input(&rig.ws, Some("sub-1"), AssemblyScope::Session),
        &resolved(false),
    )
    .await;
    let names = all_names(&registry);
    assert!(
        names.iter().any(|n| n == "comfy_list_workflows"),
        "names: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "comfy_run_workflow"),
        "names: {names:?}"
    );

    // 连接未启用时不注册（与主装配同一门控）。
    if let Some(service) = &rig.comfy {
        service
            .update_connection(&json!({ "enabled": false }))
            .unwrap();
    }
    let registry = build_subagent_registry(
        &rig.deps(&[]),
        &input(&rig.ws, Some("sub-1"), AssemblyScope::Session),
        &resolved(false),
    )
    .await;
    let names = all_names(&registry);
    assert!(
        !names.iter().any(|n| n == "comfy_list_workflows"),
        "names: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "comfy_run_workflow"),
        "names: {names:?}"
    );
    rig.cleanup();
    let _ = std::fs::remove_dir_all(&svc_dir);
}
