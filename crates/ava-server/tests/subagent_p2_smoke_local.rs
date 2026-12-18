#![allow(deprecated)]
//! P2 批次冒烟：子代理链路（local 供应商真实 API + 真实 git fixture）。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-server --test subagent_p2_smoke_local -- --ignored --nocapture`
//!
//! 覆盖：
//! - P2-1 团队工具挂载（`team_tools_enabled` → 主装配面含 Teammate/TeamStatus/
//!   SendMessage/Inbox，纯装配断言不调 API）；
//! - P2-2 worktree 隔离 + P2-4 用量回填（真实 LLM 只读 run → 无变更自动清理，
//!   `SubAgentResult` 携带 token/tool 计数）；
//! - P2-3 审批超时（真实 LLM 触发写工具 → 审批挂起 → 2s 超时自动拒绝 → 子 run
//!   存活，主工作区零写入）；
//! - R2 resume 历史复用（`subagent-compaction-history-reuse-design.md`）：同身份
//!   两段委派——第一段告知暗号，第二段 resume 后凭水合历史答出暗号。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ava_harness::agents::{builtin_agents, AgentCatalog, SubAgentHost};
use ava_harness::tools::{ApprovalOutcome, Approver, PermissionRequest};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_server::assembly::AssemblyDeps;
use ava_server::subagent::{ParentApproval, SubAgentHostImpl, SubagentWiring};

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

/// 装配依赖：注册 local 供应商（真实 OpenAiClient），其余最小面。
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

fn catalog() -> Arc<AgentCatalog> {
    let mut c = AgentCatalog::new();
    c.register_all(builtin_agents());
    Arc::new(c)
}

/// 独占临时目录（结束清理）。
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_p2_smoke_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// 最小 git 仓库 fixture：init（固定 main 分支）+ 空提交（worktree add 需要有效 HEAD）。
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

/// 审批事件收集器（ApprovalEmitter 形态）。
type Emitted = Arc<Mutex<Vec<PermissionRequest>>>;

fn collector_emit(collected: Emitted) -> ava_server::bridges::approval::ApprovalEmitter {
    Arc::new(move |r: &PermissionRequest| {
        collected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(r.clone());
    })
}

/// 永久挂起的审批器（P2-3 冒烟：模拟无人值守，等待触发超时路径）。
struct PendingApprover;

#[async_trait]
impl Approver for PendingApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        ApprovalOutcome::Deny
    }

    async fn pre_approved(&self, _request: &PermissionRequest) -> bool {
        false
    }
}

/// P2-1：`team_tools_enabled = true` 时主装配面挂载团队协作四工具
/// （Teammate/TeamStatus/SendMessage/Inbox）；关闭时不挂载。纯装配断言（provider
/// 仅用于解析，不发起 API 调用）。
#[tokio::test]
async fn team_tools_mounted_when_enabled() {
    let ws = temp_dir("team_ws");
    let data_dir = temp_dir("team_data");
    let d = deps(&ws, &data_dir);
    let make_wiring = |enabled: bool| SubagentWiring {
        emitter: Arc::new(|_: &ava_server::session_run::SessionEvent| {}),
        parent_approval: None,
        plan_gate: None,
        task_registry: Arc::new(ava_harness::agents::TaskRegistry::new()),
        expert_store: None,
        llm: None,
        team_tools_enabled: enabled,
        worktree_manager: None,
    };
    let make_input = |wiring: SubagentWiring| ava_server::assembly::AssemblyInput {
        workspace_path: ws.clone(),
        session_id: Some("p2-smoke".into()),
        model: None,
        reasoning_effort: None,
        agent_prompt: None,
        subagent: Some(wiring),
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
    };
    let names = |out: &ava_server::assembly::AssemblyOutput| {
        out.context
            .tools
            .iter()
            .map(|t| t.definition().name)
            .collect::<Vec<_>>()
    };
    let on = names(
        &ava_server::assembly::assemble(&d, make_input(make_wiring(true)))
            .await
            .expect("assemble on"),
    );
    for expected in ["Teammate", "TeamStatus", "SendMessage", "Inbox"] {
        assert!(
            on.iter().any(|n| n == expected),
            "`{expected}` missing, face: {on:?}"
        );
    }
    let off = names(
        &ava_server::assembly::assemble(&d, make_input(make_wiring(false)))
            .await
            .expect("assemble off"),
    );
    assert!(
        !off.iter().any(|n| n == "Teammate"),
        "team tools must not mount when disabled"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// P2-2 + P2-4：真实 LLM 的 worktree 隔离只读 run——无变更自动清理（不回填
/// 路径、无残留目录），结果携带 token/工具计数与成本字段。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn smoke_worktree_isolation_readonly_auto_cleanup() {
    let ws = temp_dir("wt_ws");
    let data_dir = temp_dir("wt_data");
    git_repo(&ws);
    let host = SubAgentHostImpl::new(deps(&ws, &data_dir), ws.clone(), format!("local:{MODEL}"))
        .with_catalog(catalog())
        .with_worktree_manager(Arc::new(ava_worktree::WorktreeManager::new(ws.clone())));
    let result = host
        .run_simple(
            "不要调用任何工具，直接用一句话回复：worktree smoke ok",
            ava_harness::agents::SubAgentOptions {
                agent_type: Some("explore".into()),
                isolation: Some("worktree".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run ok");
    assert_eq!(result.kind, "ok");
    assert!(
        result.output.contains("worktree smoke ok"),
        "output: {}",
        result.output
    );
    // 无变更 → 自动清理：不回填路径，worktrees 目录无残留条目。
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
    // P2-4 用量回填：真实 LLM 调用应产生非零 token 计数。
    assert!(
        result.token_count > 0,
        "token_count: {}",
        result.token_count
    );
    assert!(result.input_tokens > 0 && result.output_tokens > 0);
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// P2-3：真实 LLM 触发写工具 → Inherit 审批挂起 → 2s 超时自动拒绝（拒绝理由
/// 对模型可见）→ 子 run 存活回收输出，主工作区零写入。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn smoke_approval_timeout_auto_deny_with_real_llm() {
    let ws = temp_dir("appr_ws");
    let data_dir = temp_dir("appr_data");
    let emitted: Emitted = Arc::new(Mutex::new(Vec::new()));
    let mut metadata = HashMap::new();
    metadata.insert(
        "WriteFile".to_string(),
        ava_harness::tools::ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "test".into(),
        },
    );
    let parent = ParentApproval {
        mode: Arc::new(ava_server::sessions::SessionModeState::new(
            ava_server::sessions::ApprovalTier::Manual,
        )),
        metadata: Arc::new(std::sync::Mutex::new(metadata)),
        approver: Arc::new(PendingApprover),
        emit: collector_emit(Arc::clone(&emitted)),
        approval_timeout: Some(Duration::from_secs(2)),
    };
    let host = SubAgentHostImpl::new(deps(&ws, &data_dir), ws.clone(), format!("local:{MODEL}"))
        .with_catalog(catalog())
        .with_parent_approval(parent);
    let result = host
        .run_simple(
            "创建文件 out.txt，内容为 hello。如果该操作被拒绝，不要重试，直接回复 DENIED_OK",
            ava_harness::agents::SubAgentOptions {
                agent_type: Some("worker".into()),
                ..Default::default()
            },
        )
        .await
        .expect("run survives approval timeout");
    // 审批请求经父级通道下发（带子代理来源徽标）。
    let emitted = emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(!emitted.is_empty(), "approval request should be emitted");
    assert!(
        emitted[0]
            .source_agent_id
            .as_deref()
            .is_some_and(|b| b.starts_with("subagent:")),
        "badge: {:?}",
        emitted[0].source_agent_id
    );
    // 超时自动拒绝：主工作区零写入，子 run 存活并按指令落定。
    assert!(
        !ws.join("out.txt").exists(),
        "write must not land in main workspace"
    );
    assert_eq!(result.kind, "ok");
    assert!(
        result.output.contains("DENIED_OK"),
        "output: {}",
        result.output
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// R2 resume 历史复用（真实 LLM）：同身份两段委派——第一段告知暗号（fresh，
/// 固定身份建档）；第二段 resume_history=true 后凭水合的 sidechain 历史答出
/// 暗号（第二段 prompt 本身不含暗号）。无主会话 id → 作用域退化为 `wf`。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn smoke_sidechain_resume_reuses_history() {
    let ws = temp_dir("resume_ws");
    let data_dir = temp_dir("resume_data");
    let store_dir = ava_harness::transcript::SessionStore::new(&data_dir, &ws)
        .expect("store")
        .store_dir;
    let make_host = || {
        SubAgentHostImpl::new(deps(&ws, &data_dir), ws.clone(), format!("local:{MODEL}"))
            .with_catalog(catalog())
            .with_store_dir(store_dir.clone())
    };

    // 第一段：告知暗号（fresh run，同身份建档累积）。
    let first = make_host()
        .run_simple(
            "记住暗号：青花瓷。不要调用任何工具，直接回复「已记住」。",
            ava_harness::agents::SubAgentOptions {
                agent_type: Some("general-purpose".into()),
                agent_key: Some("smoke-secret".into()),
                ..Default::default()
            },
        )
        .await
        .expect("first run ok");
    assert_eq!(first.kind, "ok");

    // 第二段：resume 同身份——子 run 从水合历史得知暗号（prompt 不含暗号）。
    let second = make_host()
        .run_simple(
            "不要调用任何工具。仅凭你此前记忆中的暗号，直接回答暗号是什么（三个字）。",
            ava_harness::agents::SubAgentOptions {
                agent_type: Some("general-purpose".into()),
                agent_key: Some("smoke-secret".into()),
                resume_history: true,
                ..Default::default()
            },
        )
        .await
        .expect("second run ok");
    assert_eq!(second.kind, "ok");
    assert!(
        second.output.contains("青花瓷"),
        "resume 应答出暗号: {}",
        second.output
    );

    // named sidechain 单文件累积两段（无主会话 id → 作用域 wf）。
    let named = store_dir
        .join("subagents")
        .join("named-wf-smoke-secret.jsonl");
    assert!(named.exists(), "named sidechain: {}", named.display());
    let raw = std::fs::read_to_string(&named).expect("read sidechain");
    assert!(raw.contains("青花瓷"), "sidechain: {raw}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
