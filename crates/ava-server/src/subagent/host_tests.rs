//! `host` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use ava_harness::agents::builtin_agents;
use ava_harness::agents::SubAgentProgress;
use ava_harness::event::AgentEvent;
use ava_harness::message::{AgentMessage, AssistantMessage};
use ava_harness::stream::LlmStreamItem;
use ava_harness::tools::{ApprovalOutcome, ToolMetadata};
use ava_providers::ContentBlock;

use crate::assembly::test_support::{FakeProvider, ScriptedStream};
use crate::mcp::McpManager;
use crate::plugins::PluginManager;
use crate::providers::router::entry_from_input;
use crate::sessions::{ApprovalTier, Rule, RuleBehavior, SessionRuleSet, WorkflowState};

use super::*;
use serial_test::serial;

/// 单条模型路由注入自建实例（v14 后无前缀兜底，resolve 只查 models 索引）。
fn route_record() -> crate::providers::ModelRecord {
    crate::providers::ModelRecord {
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
    }
}

fn register_route(
    router: &mut crate::providers::router::ProviderRouter,
    provider: Arc<dyn ava_providers::Provider>,
) {
    router.register_route_model(route_record(), provider);
}

/// 带自定义条目（如单价）的变体。
fn register_route_with_entry(
    router: &mut crate::providers::router::ProviderRouter,
    entry: ava_providers::ModelEntry,
    provider: Arc<dyn ava_providers::Provider>,
) {
    let mut rec = route_record();
    rec.entry = entry;
    router.register_route_model(rec, provider);
}

/// 每次调用独占的临时目录（并行测试互不冲突，结束清理）。
fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ava_subagent_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// 最小装配依赖：注册 FakeProvider（vision=false），空 extra/MCP。
fn test_deps(data_dir: &Path, ws: &Path) -> AssemblyDeps {
    let mut router = crate::providers::router::ProviderRouter::new();
    register_route(&mut router, Arc::new(FakeProvider { vision: false }));
    AssemblyDeps {
        data_dir: data_dir.to_path_buf(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: "prov-a:model-a".into(),
        mcp: Arc::new(McpManager::new(ws, false)),
        plugins: Arc::new(PluginManager::new(data_dir, ws)),
        extra_tools: vec![],
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    }
}

/// 文本落定条目。
fn text_done(text: &str) -> LlmStreamItem {
    LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::Text { text: text.into() }],
        ..AssistantMessage::empty("model-a")
    })
}

/// 工具调用落定条目。
fn tool_done(id: &str, name: &str, input: serde_json::Value) -> LlmStreamItem {
    LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        }],
        ..AssistantMessage::empty("model-a")
    })
}

/// 带用量的文本落定条目。
fn text_done_with_usage(text: &str, input: u32, output: u32) -> LlmStreamItem {
    LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::Text { text: text.into() }],
        usage: ava_providers::Usage {
            input_tokens: input,
            output_tokens: output,
            ..Default::default()
        },
        ..AssistantMessage::empty("model-a")
    })
}

fn catalog() -> Arc<AgentCatalog> {
    let mut c = AgentCatalog::new();
    c.register_all(builtin_agents());
    Arc::new(c)
}

fn high_meta() -> ToolMetadata {
    ToolMetadata {
        risk_level: "high".into(),
        requires_approval: true,
        category: "test".into(),
    }
}

/// 审批请求收集器（记录 approve 调用并返回固定决策）。
struct RecordingApprover {
    outcome: ApprovalOutcome,
    requests: Mutex<Vec<PermissionRequest>>,
}

#[async_trait]
impl Approver for RecordingApprover {
    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        self.outcome
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        false
    }
}

/// 审批事件收集器。
type Emitted = Arc<Mutex<Vec<PermissionRequest>>>;

fn collector_emit(collected: Emitted) -> ApprovalEmitter {
    Arc::new(move |r: &PermissionRequest| {
        collected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(r.clone());
    })
}

fn parent_approval(
    mode: &str,
    approver: Arc<dyn Approver>,
    emit: ApprovalEmitter,
) -> ParentApproval {
    let mut metadata = HashMap::new();
    metadata.insert("WriteFile".to_string(), high_meta());
    // 模式串 → 两轴状态（plan 落工作流轴，其余落档位轴）。
    let state = SessionModeState::new(ApprovalTier::from_tier_str(mode).unwrap_or_default());
    if mode == "plan" {
        state.set_workflow(WorkflowState::Plan);
    }
    ParentApproval {
        mode: Arc::new(state),
        metadata: Arc::new(std::sync::Mutex::new(metadata)),
        approver,
        emit,
        approval_timeout: None,
    }
}

#[tokio::test]
async fn parent_cancel_token_aborts_subagent_before_request() {
    let ws = temp_dir("ws_cancel");
    let data_dir = temp_dir("data_cancel");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![vec![text_done("should never run")]],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_llm(Arc::new(scripted));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = host
        .run_simple(
            "task",
            SubAgentOptions {
                cancel: Some(cancel),
                ..Default::default()
            },
        )
        .await
        .expect("run returns");
    // 父令牌取消 → 子 run 请求前即 Aborted 收尾：零 LLM 请求，结果记 dead。
    assert!(requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty());
    assert_eq!(result.kind, "dead");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn unknown_agent_type_fails_with_available_types() {
    let ws = temp_dir("ws_unknown");
    let data_dir = temp_dir("data_unknown");
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog());
    let err = host
        .run_simple(
            "task",
            SubAgentOptions {
                agent_type: Some("nope".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("unknown subagent type `nope`"), "{err}");
    assert!(err.contains("general-purpose"), "{err}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn run_dispatches_catalog_prompt_tools_and_collects_result() {
    let ws = temp_dir("ws_dispatch");
    let data_dir = temp_dir("data_dispatch");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![vec![text_done("exploration report")]],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "explore the codebase",
            SubAgentOptions {
                agent_type: Some("explore".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // 结果汇总。
    assert_eq!(result.kind, "ok");
    assert_eq!(result.output, "exploration report");
    // 身份默认化（R2.2）：def.agent_type 兜底身份；本测试未配 store_dir，
    // named 建档降级为一次性 id（`{agent_type}-{nanos}`）。
    assert!(result
        .agent_id
        .as_deref()
        .is_some_and(|id| id.starts_with("explore-")));
    assert!(result.structured.is_none());
    // catalog 分派：系统提示词 = 定义提示词 + 最小 environment 分节；
    // 模型剥前缀；工具面按白名单收口。
    let reqs = requests.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].model, "model-a");
    let explore_prompt = builtin_agents()
        .into_iter()
        .find(|d| d.agent_type == "explore")
        .map(|d| d.system_prompt)
        .unwrap_or_default();
    let sys = reqs[0].system_prompt.as_deref().unwrap_or_default();
    assert!(sys.starts_with(&explore_prompt), "{sys}");
    // environment 分节：workspace 根（归一化后剥 verbatim 前缀）/ 平台 / 有效模型。
    let canonical_ws = ava_harness::transcript::canonical_workspace_root(&ws);
    let expected_cwd =
        ava_harness::transcript::strip_verbatim_prefix(&canonical_ws.to_string_lossy());
    assert!(
        sys.contains(&format!("- Primary working directory: {expected_cwd}")),
        "{sys}"
    );
    assert!(sys.contains("- Platform: "), "{sys}");
    assert!(
        sys.contains("- You are powered by the model prov-a:model-a."),
        "{sys}"
    );
    let names: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"ReadFile"), "names: {names:?}");
    // read_only_tools 白名单（41d2a525 起）含只读 shell 双名（Windows=PowerShell、
    // Unix=Bash，写副作用由提示词收口），不含写文件面与编排工具。
    assert!(
        names.contains(&"PowerShell") || names.contains(&"Bash"),
        "read-only 白名单含只读 shell（PowerShell/Bash 双名）（names: {names:?})"
    );
    assert!(
        !names.contains(&"WriteFile"),
        "read-only 白名单不含写文件（names: {names:?}）"
    );
    assert!(!names.contains(&"SpawnAgent"), "编排工具不进子装配面");
    // 空 history：子 run 隔离上下文。
    assert_eq!(reqs[0].messages.len(), 1);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn concurrency_quota_rejects_spawn() {
    let ws = temp_dir("ws_conc");
    let data_dir = temp_dir("data_conc");
    let registry = Arc::new(AgentRegistry::new().with_limits(Some(1), None));
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_registry(Arc::clone(&registry))
        .with_catalog(catalog());
    // 占满唯一并发槽后再触发委派（guard 在 host 构造后持有，避免借用冲突）。
    let _guard = registry.reserve_spawn_slot().expect("hold slot");
    let err = host
        .run_simple("task", SubAgentOptions::default())
        .await
        .unwrap_err();
    assert!(err.contains("concurrency limit reached"), "{err}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn depth_limit_rejects_nested_spawn() {
    let ws = temp_dir("ws_depth");
    let data_dir = temp_dir("data_depth");
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_registry(Arc::new(AgentRegistry::new().with_limits(None, Some(3))))
        .with_spawn_depth(4);
    let err = host
        .run_simple("task", SubAgentOptions::default())
        .await
        .unwrap_err();
    assert!(err.contains("depth limit"), "{err}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn trusted_runs_without_approval_channel() {
    let ws = temp_dir("ws_trusted");
    let data_dir = temp_dir("data_trusted");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            vec![tool_done(
                "t1",
                "WriteFile",
                serde_json::json!({"path": "out.txt", "content": "x"}),
            )],
            vec![text_done("wrote it")],
        ],
    );
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let approver = Arc::new(RecordingApprover {
        outcome: ApprovalOutcome::Deny,
        requests: Mutex::new(Vec::new()),
    });
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_parent_approval(parent_approval(
            "manual",
            approver,
            collector_emit(Arc::clone(&emitted)),
        ))
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "do it",
            SubAgentOptions {
                permission: SubAgentPermission::Trusted,
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // Trusted：无审批通道——不发审批事件，工具轮 + 收尾轮两次请求。
    assert!(emitted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty());
    assert_eq!(
        requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len(),
        2
    );
    assert_eq!(result.output, "wrote it");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn inherit_routes_badged_approval_through_parent_channel() {
    let ws = temp_dir("ws_inherit");
    let data_dir = temp_dir("data_inherit");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            vec![tool_done(
                "t1",
                "WriteFile",
                serde_json::json!({"path": "out.txt", "content": "x"}),
            )],
            vec![text_done("blocked, moving on")],
        ],
    );
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let approver = Arc::new(RecordingApprover {
        outcome: ApprovalOutcome::Deny,
        requests: Mutex::new(Vec::new()),
    });
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_parent_approval(parent_approval(
            "manual",
            approver,
            collector_emit(Arc::clone(&emitted)),
        ))
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "do it",
            // worker（"*" 白名单）使 WriteFile 在子装配面内，审批桥才被触达。
            SubAgentOptions {
                agent_type: Some("worker".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // Inherit：审批请求带子代理来源徽标走父级通道；拒绝后阻断（error 结果落定）。
    let emitted = emitted.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].tool_name, "WriteFile");
    let badge = emitted[0].source_agent_id.as_deref().expect("badge");
    assert!(badge.starts_with("subagent:"), "badge: {badge}");
    // 结果正常回收（阻断以 error 工具结果落定，子 run 继续）。
    assert_eq!(result.output, "blocked, moving on");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// 长时间挂起的审批器（deny-after-timeout 测试用：sleep 远超测试时限）。
struct SlowApprover;

#[async_trait]
impl Approver for SlowApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        ApprovalOutcome::Once
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        false
    }
}

#[tokio::test]
async fn approval_timeout_denies_and_subagent_run_survives() {
    let ws = temp_dir("ws_timeout_deny");
    let data_dir = temp_dir("data_timeout_deny");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            vec![tool_done(
                "t1",
                "WriteFile",
                serde_json::json!({"path": "out.txt", "content": "x"}),
            )],
            vec![text_done("fallback after timeout")],
        ],
    );
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let mut parent = parent_approval(
        "manual",
        Arc::new(SlowApprover),
        collector_emit(Arc::clone(&emitted)),
    );
    parent.approval_timeout = Some(Duration::from_millis(50));
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_parent_approval(parent)
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "do it",
            SubAgentOptions {
                agent_type: Some("worker".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // 审批请求仍下发父级通道（超时前 emit 先发生）。
    assert_eq!(
        emitted.lock().unwrap_or_else(PoisonError::into_inner).len(),
        1
    );
    // 超时自动拒绝：工具未执行，子 run 以 error 结果落定后继续存活。
    assert_eq!(result.output, "fallback after timeout");
    assert!(!ws.join("out.txt").exists(), "工具不应被执行");
    // 拒绝理由对模型可见（第二轮请求的 tool result 文本）。
    let reqs = requests.lock().unwrap_or_else(PoisonError::into_inner);
    let second = serde_json::to_string(&reqs[1].messages).unwrap_or_default();
    assert!(
        second.contains("approval timed out"),
        "deny reason visible to model: {second}"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn approval_timeout_passthrough_for_prompt_approver() {
    let ws = temp_dir("ws_timeout_pass");
    let data_dir = temp_dir("data_timeout_pass");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            vec![tool_done(
                "t1",
                "WriteFile",
                serde_json::json!({"path": "out.txt", "content": "x"}),
            )],
            vec![text_done("approved path")],
        ],
    );
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let mut parent = parent_approval(
        "manual",
        Arc::new(RecordingApprover {
            outcome: ApprovalOutcome::Once,
            requests: Mutex::new(Vec::new()),
        }),
        collector_emit(Arc::clone(&emitted)),
    );
    parent.approval_timeout = Some(Duration::from_secs(5));
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_parent_approval(parent)
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "do it",
            SubAgentOptions {
                agent_type: Some("worker".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // 快速审批不受超时包装干扰：工具放行执行，子 run 继续。
    assert_eq!(result.output, "approved path");
    assert!(ws.join("out.txt").exists(), "工具应被执行");
    let reqs = requests.lock().unwrap_or_else(PoisonError::into_inner);
    let second = serde_json::to_string(&reqs[1].messages).unwrap_or_default();
    assert!(
        !second.contains("approval timed out"),
        "无超时拒绝文案: {second}"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// 最小 git 仓库 fixture：init（固定 main 分支）+ 空提交（worktree add 需要
/// 有效 HEAD）。
fn git_repo(dir: &Path) {
    let init = std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(dir)
        .output()
        .expect("spawn git init");
    assert!(
        init.status.success(),
        "git init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let commit = std::process::Command::new("git")
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ])
        .current_dir(dir)
        .output()
        .expect("spawn git commit");
    assert!(
        commit.status.success(),
        "git commit: {}",
        String::from_utf8_lossy(&commit.stderr)
    );
}

#[tokio::test]
async fn worktree_isolation_fails_hard_without_manager() {
    let ws = temp_dir("ws_wt_nomanager");
    let data_dir = temp_dir("data_wt_nomanager");
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog());
    let err = host
        .run_simple(
            "task",
            SubAgentOptions {
                isolation: Some("worktree".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    // 显式意图不被静默降级：请求隔离而无 manager 时硬失败。
    assert!(err.contains("worktree isolation requested"), "{err}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn worktree_isolation_cleans_up_when_no_changes() {
    let ws = temp_dir("ws_wt_clean");
    let data_dir = temp_dir("data_wt_clean");
    git_repo(&ws);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![vec![text_done("read-only exploration")]],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_worktree_manager(Arc::new(ava_worktree::WorktreeManager::new(ws.clone())))
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "explore",
            SubAgentOptions {
                agent_type: Some("explore".into()),
                isolation: Some("worktree".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // 只读 run 无变更：worktree 自动清理，不回填路径、不追加提示。
    assert_eq!(result.output, "read-only exploration");
    assert!(result.worktree_path.is_none(), "no changes → path None");
    let worktrees = ws.join(".claude").join("worktrees");
    let leftovers: Vec<String> = std::fs::read_dir(&worktrees)
        .map(|rd| {
            rd.filter_map(std::result::Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "worktrees dir should be empty: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn worktree_isolation_keeps_changes_with_hint() {
    let ws = temp_dir("ws_wt_keep");
    let data_dir = temp_dir("data_wt_keep");
    git_repo(&ws);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            vec![tool_done(
                "t1",
                "WriteFile",
                serde_json::json!({"path": "out.txt", "content": "x"}),
            )],
            vec![text_done("wrote in worktree")],
        ],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_worktree_manager(Arc::new(ava_worktree::WorktreeManager::new(ws.clone())))
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "write it",
            SubAgentOptions {
                agent_type: Some("worker".into()),
                permission: SubAgentPermission::Trusted,
                isolation: Some("worktree".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    // 有变更：保留 worktree + output 追加合并提示 + 回填路径。
    assert!(
        result.output.contains("wrote in worktree"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("[worktree]"),
        "hint appended: {}",
        result.output
    );
    let path = result.worktree_path.expect("worktree path kept");
    assert!(path.contains("agent-"), "agent-slug path: {path}");
    let wt = Path::new(&path);
    assert!(wt.join("out.txt").exists(), "file written inside worktree");
    assert!(!ws.join("out.txt").exists(), "main workspace untouched");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn plan_gate_forces_readonly_even_trusted() {
    let ws = temp_dir("ws_plan");
    let data_dir = temp_dir("data_plan");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(
        Arc::clone(&requests),
        vec![
            vec![tool_done(
                "t1",
                "WriteFile",
                serde_json::json!({"path": "out.txt", "content": "x"}),
            )],
            vec![text_done("cannot write in plan mode")],
        ],
    );
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_plan_gate(Arc::new(|| true))
        .with_parent_approval(parent_approval(
            "manual",
            Arc::new(RecordingApprover {
                outcome: ApprovalOutcome::Deny,
                requests: Mutex::new(Vec::new()),
            }),
            collector_emit(Arc::clone(&emitted)),
        ))
        .with_llm(Arc::new(scripted));
    let progress: Arc<Mutex<Vec<SubAgentProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_progress = Arc::clone(&progress);
    let result = host
        .run(
            "do it",
            // worker（"*" 白名单）使 WriteFile 在面内，门禁才被触达（find_tool 先于 hook）。
            SubAgentOptions {
                agent_type: Some("worker".into()),
                permission: SubAgentPermission::Trusted,
                ..Default::default()
            },
            Some(Box::new(move |p: SubAgentProgress| {
                sink_progress
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(p);
            })),
        )
        .await
        .expect("run ok");
    // plan 门禁优先于 Trusted：阻断且不产生审批请求。
    assert!(emitted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty());
    assert_eq!(result.output, "cannot write in plan mode");
    // 阻断以 error 工具结果落定，进度事件携带失败状态与 reason。
    let progress = progress.lock().unwrap_or_else(PoisonError::into_inner);
    let write_progress = progress
        .iter()
        .find(|p| p.last_tool_status.as_deref() == Some("error"))
        .expect("write blocked surfaces as error progress");
    assert_eq!(write_progress.last_tool.as_deref(), Some("WriteFile"));
    assert!(
        write_progress
            .last_tool_result
            .as_deref()
            .is_some_and(|r| r.contains("plan 模式下子代理仅限只读工具")),
        "reason: {:?}",
        write_progress.last_tool_result
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn progress_reports_boundaries_and_usage() {
    let ws = temp_dir("ws_progress");
    let data_dir = temp_dir("data_progress");
    let scripted = ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![
            vec![tool_done(
                "t1",
                "ReadFile",
                serde_json::json!({"path": "missing.txt"}),
            )],
            vec![text_done_with_usage("final report", 30, 5)],
        ],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_llm(Arc::new(scripted));
    let progress: Arc<Mutex<Vec<SubAgentProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_progress = Arc::clone(&progress);
    let result = host
        .run(
            "read stuff",
            SubAgentOptions {
                agent_type: Some("explore".into()),
                ..Default::default()
            },
            Some(Box::new(move |p: SubAgentProgress| {
                sink_progress
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(p);
            })),
        )
        .await
        .expect("run ok");
    assert_eq!(result.output, "final report");
    assert_eq!(result.tool_count, 1);
    assert_eq!(result.token_count, 35);
    let progress = progress.lock().unwrap_or_else(PoisonError::into_inner);
    // 事件贯穿同一 agent_id，工具边界与最终态均送达。
    let agent_id = result.agent_id.expect("agent id");
    assert!(progress.iter().all(|p| p.agent_id == agent_id));
    assert!(progress
        .iter()
        .any(|p| p.last_tool.as_deref() == Some("ReadFile")));
    let last = progress.last().expect("final progress");
    assert_eq!(last.thought, "final report");
    assert_eq!(last.tool_count, 1);
    assert_eq!(last.tokens, 35);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn structured_output_extracted_from_code_fence() {
    let ws = temp_dir("ws_struct");
    let data_dir = temp_dir("data_struct");
    let scripted = ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![vec![text_done("result:\n```json\n{\"a\": 1}\n```")]],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "task",
            SubAgentOptions {
                structured_output: true,
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    assert_eq!(result.structured, Some(serde_json::json!({"a": 1})));
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn sidechain_transcript_persists_child_messages() {
    let ws = temp_dir("ws_side");
    let data_dir = temp_dir("data_side");
    let store = temp_dir("store_side");
    let scripted = ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![vec![text_done("final report")]],
    );
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple("task", SubAgentOptions::default())
        .await
        .expect("run ok");
    let agent_id = result.agent_id.expect("agent id = sidechain session id");
    let path = store.join("subagents").join(format!("{agent_id}.jsonl"));
    let content = std::fs::read_to_string(&path).expect("sidechain transcript exists");
    assert!(content.contains("task"), "prompt persisted: {content}");
    assert!(
        content.contains("final report"),
        "assistant output persisted: {content}"
    );
    // 终态 result item（每 run 一条）：正常完成落 `completed`。
    let last = content.lines().next_back().expect("sidechain has lines");
    let v: serde_json::Value = serde_json::from_str(last).expect("last line is json");
    assert_eq!(v["type"], "result", "sidechain tail: {content}");
    assert_eq!(v["result"], "completed", "sidechain tail: {content}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
#[serial]
fn absorb_keeps_last_nonempty_assistant_text() {
    // thinking 模型最终轮 text 常为空白：output 应保留最后一条有效汇报，
    // 全程累积仅进 narrative（progress thought 快照），不污染 output。
    // 聚合口径公共化至 harness `agent_runtime::sink`（S1），此处经 `ProgressState`
    // 方法化 `absorb` 验证同一语义。
    let mut state = ava_harness::agent_runtime::sink::ProgressState::default();
    let msg = |text: &str| {
        AgentMessage::Assistant(AssistantMessage {
            content: vec![ContentBlock::Text { text: text.into() }],
            ..AssistantMessage::empty("model-a")
        })
    };
    state.absorb(&AgentEvent::MessageEnd {
        message: msg("中间过程叙述"),
    });
    state.absorb(&AgentEvent::MessageEnd {
        message: msg("\n\n"),
    });
    assert_eq!(state.text, "中间过程叙述", "output 取最后一条非空正文");
    assert_eq!(
        state.narrative, "中间过程叙述\n\n",
        "narrative 保持全程累积"
    );
}

#[tokio::test]
async fn opts_turns_and_system_prompt_override_catalog() {
    let ws = temp_dir("ws_opts");
    let data_dir = temp_dir("data_opts");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(Arc::clone(&requests), vec![vec![text_done("ok")]]);
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "task",
            SubAgentOptions {
                agent_type: Some("explore".into()),
                system_prompt: Some("custom prompt".into()),
                max_tokens: Some(77),
                max_turns: Some(2),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    assert_eq!(result.output, "ok");
    let reqs = requests.lock().unwrap_or_else(PoisonError::into_inner);
    // opts.system_prompt 直传优先于 catalog 分派（其后仍拼接 environment 分节）。
    let sys = reqs[0].system_prompt.as_deref().unwrap_or_default();
    assert!(sys.starts_with("custom prompt"), "{sys}");
    assert!(sys.contains("# Environment"), "{sys}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn result_cost_computed_from_provider_pricing() {
    let ws = temp_dir("ws_cost");
    let data_dir = temp_dir("data_cost");
    // 带「每千 Token」单价的路由表（input $0.002 / output $0.006）。
    let raw = serde_json::json!({
        "prices": [{
            "range_name": "Default",
            "prices": [
                { "type": "input_tokens_1k", "price": "0.002", "price_unit": "每千Token" },
                { "type": "output_tokens_1k", "price": "0.006", "price_unit": "每千Token" }
            ]
        }]
    });
    let entry = ava_providers::models::build_entry(
        "prov-a",
        "model-a",
        "model-a",
        ava_providers::models::ModelKind::Chat,
        &raw,
        None,
    );
    let mut router = crate::providers::router::ProviderRouter::new();
    register_route_with_entry(&mut router, entry, Arc::new(FakeProvider { vision: false }));
    let deps = AssemblyDeps {
        router: Arc::new(std::sync::Mutex::new(router)),
        ..test_deps(&data_dir, &ws)
    };
    let scripted = ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![vec![text_done_with_usage("final report", 30, 5)]],
    );
    let host = SubAgentHostImpl::new(deps, ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple("task", SubAgentOptions::default())
        .await
        .expect("run ok");
    // 30/1000 * 0.002 + 5/1000 * 0.006 = 0.00009。
    assert!(
        (result.cost_usd - 0.00009).abs() < 1e-12,
        "cost: {}",
        result.cost_usd
    );
    assert_eq!(result.input_tokens, 30);
    assert_eq!(result.output_tokens, 5);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn session_rules_apply_to_inherit_bridge() {
    // 规则集共享读数：deny 规则经共享 SessionModeState 对子代理生效。
    let mode = Arc::new(SessionModeState::new(ApprovalTier::Manual));
    mode.set_rules(SessionRuleSet {
        rules: vec![Rule::tool("WriteFile", RuleBehavior::Deny)],
        risk_overrides: Default::default(),
    });
    let host_mode = Arc::clone(&mode);
    let probe = Arc::new(move || host_mode.is_plan());
    // plan 探针读同一状态；规则集由判定层内部消费（此处验证共享 Arc 读数）。
    assert!(!probe());
    mode.set_workflow(WorkflowState::Plan);
    assert!(probe());
}

/// 指定 Provider 的装配依赖（压缩器故障路径测试用）。
fn deps_with(
    data_dir: &Path,
    ws: &Path,
    provider: Arc<dyn ava_providers::Provider>,
) -> AssemblyDeps {
    let mut router = crate::providers::router::ProviderRouter::new();
    register_route(&mut router, provider);
    AssemblyDeps {
        router: Arc::new(std::sync::Mutex::new(router)),
        ..test_deps(data_dir, ws)
    }
}

/// 超阈值 prompt（800KB ≈ 200K tokens > 未知模型派生阈值 187K = 200K − 13K）。
fn huge_prompt() -> String {
    format!("explore: {}", "x".repeat(800_000))
}

#[tokio::test]
async fn over_threshold_run_compacts_and_persists_sidechain_notice() {
    let ws = temp_dir("ws_compact");
    let data_dir = temp_dir("data_compact");
    let store = temp_dir("store_compact");
    // 汇报响应放大到 ≈50Kt：run2 的保留窗走查（retain = 200K × 0.16 = 32K）
    // 须在汇报处成型（cutoff=1），折叠 [超大 prompt]。
    let report = format!("final report. {}", "a".repeat(200_000));
    // 管线语义：run1 首轮单 user 全史走查在 index=0 成型 → adjusted ≤ from
    // → 无可折，零缩减放行；run2 resume 追加新 prompt 后历史超阈值，保留窗
    // 折叠 [超大 prompt]（视图 = [摘要 user, 汇报, 新 prompt]）并落盘
    // sidechain notice。
    let requests1 = Arc::new(Mutex::new(Vec::new()));
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    let scripted1 = ScriptedStream::new(Arc::clone(&requests1), vec![vec![text_done(&report)]]);
    let scripted2 = ScriptedStream::new(Arc::clone(&requests2), vec![vec![text_done(&report)]]);
    let opts = SubAgentOptions {
        agent_key: Some("k1".into()),
        ..Default::default()
    };
    let host1 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted1));
    host1
        .run_simple(&huge_prompt(), opts.clone())
        .await
        .expect("run1 ok");
    let host2 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted2));
    let result = host2
        .run_simple(
            "next step",
            SubAgentOptions {
                agent_key: Some("k1".into()),
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("run2 ok");
    assert!(result.output.contains("final report"));
    // run2 首请求视图已压缩：[摘要 user, assistant 汇报, 新 prompt]
    // （sessionMemory 保留窗口，原 prompt 折入边界）。
    let reqs = requests2.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].messages.len(), 3);
    let sent = serde_json::to_string(&reqs[0].messages).unwrap_or_default();
    assert!(
        sent.contains("hi"),
        "summary user message in view: {}",
        sent.len()
    );
    assert!(
        sent.contains("final report"),
        "近期汇报保留原文: {}",
        sent.len()
    );
    // sidechain notice 落盘（kind="compacted"），payload 可反序列化且边界=1
    // （sessionMemory 保留窗口 [汇报, 新 prompt]）。
    let agent_id = result.agent_id.expect("agent id");
    let content =
        std::fs::read_to_string(store.join("subagents").join(format!("{agent_id}.jsonl")))
            .expect("sidechain transcript exists");
    let notice = content
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["type"] == "notice" && v["subtype"] == "compacted")
        .expect("compacted notice persisted");
    let text = notice["message"]["content"][0]["text"]
        .as_str()
        .expect("payload text");
    let payload: ava_harness::compaction::PersistedCompaction =
        serde_json::from_str(text).expect("payload json");
    assert_eq!(payload.boundary, 1);
    assert_eq!(&*payload.source, "auto");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

/// send_message 恒失败的 Provider（压缩摘要故障路径；stream_message 同 FakeProvider）。
struct FailingProvider;

#[async_trait::async_trait]
impl ava_providers::Provider for FailingProvider {
    async fn send_message(
        &self,
        _r: &ava_providers::MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> Result<ava_providers::MessageResponse, ava_providers::ApiError> {
        Err(ava_providers::ApiError::MissingField(
            "compaction down".into(),
        ))
    }

    async fn stream_message(
        &self,
        _r: &ava_providers::MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> Result<ava_providers::provider::EventStream, ava_providers::ApiError> {
        Err(ava_providers::ApiError::MissingField("no stream".into()))
    }

    fn kind(&self) -> ava_providers::ProviderKind {
        ava_providers::ProviderKind::OpenAiCompatible
    }
}

#[tokio::test]
async fn compaction_failure_does_not_block_subagent_run() {
    let ws = temp_dir("ws_compact_fail");
    let data_dir = temp_dir("data_compact_fail");
    let store = temp_dir("store_compact_fail");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(Arc::clone(&requests), vec![vec![text_done("survived")]]);
    let host = SubAgentHostImpl::new(
        deps_with(&data_dir, &ws, Arc::new(FailingProvider)),
        ws.clone(),
        "prov-a:model-a",
    )
    .with_catalog(catalog())
    .with_store_dir(store.clone())
    .with_llm(Arc::new(scripted));
    let prompt = huge_prompt();
    let result = host
        .run_simple(&prompt, SubAgentOptions::default())
        .await
        .expect("run ok");
    // 摘要失败不阻断：视图原样放行（仍是原 prompt 单条），run 正常产出。
    assert_eq!(result.output, "survived");
    let reqs = requests.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs[0].messages.len(), 1);
    let sent = serde_json::to_string(&reqs[0].messages).unwrap_or_default();
    assert!(
        sent.contains("explore:"),
        "original prompt passthrough: {}",
        sent.len()
    );
    // 失败不落盘 compacted notice。
    let agent_id = result.agent_id.expect("agent id");
    let content =
        std::fs::read_to_string(store.join("subagents").join(format!("{agent_id}.jsonl")))
            .expect("sidechain transcript exists");
    assert!(
        !content.contains("\"compacted\""),
        "no compacted notice: {}",
        content.len()
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

// ---- 身份模型与 resume 水合（R2.2/R2.3/R2.4/R2.5，设计 §5 Commit 3）----

/// 请求消息首文本块投影（LlmRequestContext.messages 为转换后 InputMessage）。
fn msg_text(m: &ava_providers::InputMessage) -> String {
    m.content
        .iter()
        .find_map(|b| match b {
            ava_providers::InputContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// 身份命名（R2.2/R2.3）：agent_key + 主会话 id 前 8 位 →
/// `named-sess-123-k1.jsonl` 固定文件；同身份跨 run 命中同一 JSONL 累积，
/// 但 resume=false 不水合（请求仍是单条 prompt）。
#[tokio::test]
async fn named_identity_uses_scoped_fixed_file_and_accumulates() {
    let ws = temp_dir("ws_named");
    let data_dir = temp_dir("data_named");
    let store = temp_dir("store_named");
    // 双 run 各自独立脚本流 + 独立请求收集器（ScriptedStream 按收集器长度索引脚本）。
    let requests1 = Arc::new(Mutex::new(Vec::new()));
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    let scripted1 = ScriptedStream::new(Arc::clone(&requests1), vec![vec![text_done("one")]]);
    let scripted2 = ScriptedStream::new(Arc::clone(&requests2), vec![vec![text_done("two")]]);
    let host1 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_main_session_id("sess-12345678-9abc")
        .with_llm(Arc::new(scripted1));
    let opts = SubAgentOptions {
        agent_key: Some("k1".into()),
        ..Default::default()
    };
    let r1 = host1
        .run_simple("task one", opts.clone())
        .await
        .expect("run1 ok");
    assert_eq!(r1.agent_id.as_deref(), Some("named-sess-123-k1"));
    let file = store.join("subagents").join("named-sess-123-k1.jsonl");
    assert!(file.exists(), "named sidechain file created");
    // 同身份第二 run：resume=false → 同文件续写但不水合。
    let host2 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_main_session_id("sess-12345678-9abc")
        .with_llm(Arc::new(scripted2));
    let r2 = host2
        .run_simple(
            "task two",
            SubAgentOptions {
                agent_key: Some("k1".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run2 ok");
    assert_eq!(
        r2.agent_id.as_deref(),
        Some("named-sess-123-k1"),
        "同身份命中同一文件"
    );
    let reqs = requests2.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].messages.len(), 1, "resume=false 不水合历史");
    assert_eq!(msg_text(&reqs[0].messages[0]), "task two");
    drop(reqs);
    let content = std::fs::read_to_string(&file).expect("read named file");
    assert!(
        content.contains("task one") && content.contains("task two"),
        "同文件累积"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

/// resume 水合（R2.4）：同身份第二 run 请求视图 =
/// [user(首 run prompt), assistant(首 run 汇报), user(新 prompt)]。
#[tokio::test]
async fn resume_hydrates_history_in_order() {
    let ws = temp_dir("ws_resume");
    let data_dir = temp_dir("data_resume");
    let store = temp_dir("store_resume");
    // 双 run 各自独立脚本流 + 独立请求收集器。
    let requests1 = Arc::new(Mutex::new(Vec::new()));
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    let scripted1 = ScriptedStream::new(
        Arc::clone(&requests1),
        vec![vec![text_done("first report")]],
    );
    let scripted2 = ScriptedStream::new(
        Arc::clone(&requests2),
        vec![vec![text_done("second report")]],
    );
    let opts = SubAgentOptions {
        agent_key: Some("k1".into()),
        ..Default::default()
    };
    let host1 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted1));
    host1
        .run_simple("first task", opts.clone())
        .await
        .expect("run1 ok");
    let host2 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted2));
    host2
        .run_simple(
            "second task",
            SubAgentOptions {
                agent_key: Some("k1".into()),
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("run2 ok");
    let reqs = requests2.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    let msgs = &reqs[0].messages;
    assert_eq!(msgs.len(), 3, "历史 2 条 + 新 prompt 1 条");
    let texts: Vec<String> = msgs.iter().map(msg_text).collect();
    assert_eq!(texts, vec!["first task", "first report", "second task"]);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

/// 边界恢复端到端（R2.4）：run2 超阈值触发 auto 压缩，但保留窗走查在超大
/// prompt 处成型后折叠区间仅 [首轮历史]（≈7t），低于资格下限（10K）→ 零缩减
/// 不落盘；run3 resume 以全史视图触发压缩，保留窗走查在超大汇报（≈50Kt）处
/// 成型（cutoff=3），折叠 [首轮历史, 超大 prompt]（≈200Kt）落盘边界 → 请求
/// 视图 = [新摘要, assistant 汇报, 新 prompt]，超大 prompt 与首轮历史折入
/// 新摘要不再进视图。
#[tokio::test]
async fn resume_restores_compaction_boundary_after_auto_compact() {
    let ws = temp_dir("ws_bdry");
    let data_dir = temp_dir("data_bdry");
    let store = temp_dir("store_bdry");
    // 三轮各自独立脚本流 + 独立请求收集器。
    let requests1 = Arc::new(Mutex::new(Vec::new()));
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    let requests3 = Arc::new(Mutex::new(Vec::new()));
    let scripted1 = ScriptedStream::new(
        Arc::clone(&requests1),
        vec![vec![text_done("first report")]],
    );
    // 汇报响应放大到 ≈50Kt：run3 的保留窗走查（retain = (200K−20K)×0.16 ≈28.8K）
    // 须在该汇报处成型（cutoff=3），折叠 [首轮历史, 超大 prompt]。
    let scripted2 = ScriptedStream::new(
        Arc::clone(&requests2),
        vec![vec![text_done(&format!(
            "final report. {}",
            "a".repeat(200_000)
        ))]],
    );
    let scripted3 = ScriptedStream::new(
        Arc::clone(&requests3),
        vec![vec![text_done("resumed report")]],
    );
    let opts = SubAgentOptions {
        agent_key: Some("k1".into()),
        ..Default::default()
    };
    let host1 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted1));
    host1
        .run_simple("first task", opts.clone())
        .await
        .expect("run1 ok");
    let host2 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted2));
    host2
        .run_simple(
            &huge_prompt(),
            SubAgentOptions {
                agent_key: Some("k1".into()),
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("run2 ok");
    let host3 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted3));
    host3
        .run_simple(
            "next step",
            SubAgentOptions {
                agent_key: Some("k1".into()),
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("run3 ok");
    let reqs = requests3.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    let msgs = &reqs[0].messages;
    // 保留窗 [assistant 汇报, 新 prompt]（cutoff=3）——超大 prompt 与首轮历史
    // 折入新摘要，视图 = [新摘要, 汇报, 新 prompt]。
    assert_eq!(msgs.len(), 3, "视图 = [新摘要, assistant 汇报, 新 prompt]");
    assert!(
        msg_text(&msgs[0]).contains("hi"),
        "FakeProvider 摘要文本进视图"
    );
    assert!(
        msg_text(&msgs[1]).contains("final report"),
        "保留窗口保留近期汇报原文"
    );
    assert_eq!(msg_text(&msgs[2]), "next step");
    let sent = serde_json::to_string(msgs).unwrap_or_default();
    assert!(
        !sent.contains("explore: xxxxx"),
        "超大 prompt 已折叠出视图: {}",
        sent.len()
    );
    assert!(
        !sent.contains("first report"),
        "首轮历史已折入新摘要: {}",
        sent.len()
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

/// 指纹失败回退（R2.4）：notice payload 边界指纹与水合历史不符 →
/// from_persisted 拒绝 → 保守回退全史（视图含原始首条 prompt，无摘要）。
#[tokio::test]
async fn resume_falls_back_to_full_history_on_fingerprint_mismatch() {
    let ws = temp_dir("ws_bdry_bad");
    let data_dir = temp_dir("data_bdry_bad");
    let store = temp_dir("store_bdry_bad");
    // 双 run 各自独立脚本流 + 独立请求收集器。
    let requests1 = Arc::new(Mutex::new(Vec::new()));
    let requests2 = Arc::new(Mutex::new(Vec::new()));
    let scripted1 = ScriptedStream::new(
        Arc::clone(&requests1),
        vec![vec![text_done("first report")]],
    );
    let scripted2 = ScriptedStream::new(
        Arc::clone(&requests2),
        vec![vec![text_done("second report")]],
    );
    let opts = SubAgentOptions {
        agent_key: Some("k1".into()),
        ..Default::default()
    };
    let host1 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted1));
    let r1 = host1
        .run_simple("first task", opts.clone())
        .await
        .expect("run1 ok");
    // 手工 seed 一条指纹错误的 compacted notice（指向同一 named 文件）。
    let subagents = store.join("subagents");
    let agent_id = r1.agent_id.expect("named agent id");
    let mut s = ava_harness::transcript::Session::open_or_start(&subagents, &ws, &agent_id)
        .expect("reopen named session");
    let payload = serde_json::json!({
        "summary": "hi",
        "boundary": 1,
        "boundary_tail": "WRONG",
        "source": "auto",
        "compaction_count": 1,
        "pre_tokens": 200000,
        "post_tokens": 10,
        "compacted_at": "2026-10-07T00:00:00Z",
    });
    s.append_notice(
        &ava_harness::transcript::next_uuid(),
        "compacted",
        &payload.to_string(),
    )
    .expect("seed bad notice");
    let host2 = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted2));
    host2
        .run_simple(
            "second task",
            SubAgentOptions {
                agent_key: Some("k1".into()),
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("run2 ok");
    let reqs = requests2.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    let msgs = &reqs[0].messages;
    assert_eq!(msgs.len(), 3, "指纹失败 → 全史水合，不折叠");
    let texts: Vec<String> = msgs.iter().map(msg_text).collect();
    assert_eq!(
        texts,
        vec!["first task", "first report", "second task"],
        "原始首条 prompt 完整保留（无摘要替换）"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

/// 同身份串行（R2.5）：宿主持有身份锁期间，同身份 run 阻塞在锁上
/// （零 LLM 请求）；释放后 run 完成。
#[tokio::test]
// 测试意图即持锁跨 await（模拟长 run 占锁），lint 例外有据。
#[allow(clippy::await_holding_invalid_type)]
async fn same_identity_runs_serialize_on_lock() {
    let ws = temp_dir("ws_lock");
    let data_dir = temp_dir("data_lock");
    let store = temp_dir("store_lock");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(Arc::clone(&requests), vec![vec![text_done("ok")]]);
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_catalog(catalog())
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted));
    // 测试线程先持有身份锁（与 run_inner 步骤 2.5 同一 insert-or-get 槽）。
    let lock = host.named_lock("k1");
    let guard = lock.lock().await;
    let handle = tokio::spawn(async move {
        host.run_simple(
            "task",
            SubAgentOptions {
                agent_key: Some("k1".into()),
                ..Default::default()
            },
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!handle.is_finished(), "同身份 run 应阻塞在身份锁上");
    assert!(
        requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty(),
        "持锁期间零 LLM 请求"
    );
    drop(guard);
    let result = handle.await.expect("join").expect("run ok");
    assert_eq!(result.output, "ok");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}

/// 无身份忽略 resume（R2.2）：无 catalog 且无 agent_key 时 identity = None，
/// resume_history 被忽略——一次性 id + 单条 prompt 启动（现状行为）。
#[tokio::test]
async fn no_identity_ignores_resume_history() {
    let ws = temp_dir("ws_noid");
    let data_dir = temp_dir("data_noid");
    let store = temp_dir("store_noid");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let scripted = ScriptedStream::new(Arc::clone(&requests), vec![vec![text_done("ok")]]);
    let host = SubAgentHostImpl::new(test_deps(&data_dir, &ws), ws.clone(), "prov-a:model-a")
        .with_store_dir(store.clone())
        .with_llm(Arc::new(scripted));
    let result = host
        .run_simple(
            "task",
            SubAgentOptions {
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    let agent_id = result.agent_id.expect("one-shot agent id");
    assert!(
        !agent_id.starts_with("named-"),
        "无身份 → 一次性 id（非 named 文件）: {agent_id}"
    );
    let reqs = requests.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].messages.len(), 1, "无身份 resume 被忽略");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&store);
}
