//! `ava` CLI（M10e-3 起为 harness 最小宿主）。
//!
//! 支持：
//! - 子命令：config / doctor
//! - 非交互 print 模式：`-p "prompt"` 输出后退出
//! - REPL 模式：逐行交互，`/resume` / `/exit` / `/help`
//! - `--continue` / `--resume [sessionId]` 会话恢复
//! - `--output-format text|json|stream-json`
//! - `--tools` / `--allowed-tools` / `--disallowed-tools` 工具过滤
//! - `--permission-mode` / `--dangerously-skip-permissions` 权限控制
//! - `--system-prompt` / `--append-system-prompt` / `--json-schema` 等
//!
//! 装配形态：provider 直连（`ProviderLlmStream`）+ `builtin_tools` 工具面 +
//! `ava_harness::tools::system_prompt` 提示词 + `run_agent_loop` 主循环 + transcript
//! 落盘 + 本地轻量 steering 队列 + hooks 桥 + 记忆分节。上下文压缩与 fallback
//! 模型在最小宿主下不提供；thinking/reasoning_effort 经 CLI 参数直连循环配置。

// 单用户 CLI：仍使用进程级过渡 API（SessionStore::new / MemoryPaths::resolve），
// 与 ava-server 的分区显式化收口解耦。
#![allow(deprecated)]

mod commands;
mod config;
mod session;
mod slash;
mod skill_observer;
mod steering;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use clap::Parser;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::agents::{
    builtin_agents, extract_structured_output, load_agents_from_dir, load_agents_from_json,
    AgentCatalog, AgentSource, MessageBus, SubAgentHost, SubAgentOptions, SubAgentProgress,
    SubAgentProgressFn, SubAgentResult, TaskRegistry,
};
use ava_harness::config::LoopConfig;
use ava_harness::context::AgentContext;
use ava_harness::event::{AgentEvent, EventSink};
use ava_harness::hooks::{
    AfterToolCall, AfterToolCallInput, AfterToolCallResult, BeforeToolCallInput,
    BeforeToolCallResult, ConvertToLlm, TransformContext,
};
use ava_harness::message::{AgentMessage, AssistantMessage, ToolResultMessage};
use ava_harness::runner::run_agent_loop;
use ava_harness::stream::{LlmStream, StreamDelta};
use ava_harness::tool::AgentTool;
use ava_harness::ProviderLlmStream;
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::provider::Provider;
use ava_providers::types::{
    ContentBlock, InputContentBlock, InputMessage, ReasoningEffort, Role, ThinkingConfig,
    ThinkingKind, ToolCall, ToolResultContentBlock,
};
use ava_toolkit::{builtin_tools, ExecuteDeferredTool, Registry, ToolSearch, ToolSuggest, Workspace};
use ava_harness::tools::permission::{
    ApprovalOutcome, Approver, Decision, PermissionEngine, PermissionRequest,
};
use ava_harness::tools::ports::SessionObserver;
use ava_harness::tools::system_prompt::{
    default_system_prompt, environment_section, SystemPromptBuilder, SystemPromptSection,
};
use ava_harness::tools::{ToolMetadata, ToolRegistry};
use ava_harness::transcript::{next_uuid, Session, SessionStore};

use crate::config::{CliArgs, CliConfig};
use crate::session::{SessionState, SessionStateHandle};

// ══════════════════════════════════════════════════════════════════════════════
// Permission Engine — 映射 --permission-mode 和 --dangerously-skip-permissions
// ══════════════════════════════════════════════════════════════════════════════

/// ava 真实只读工具名（只读免审批语义）。
const READONLY_TOOLS: &[&str] = &[
    "ReadFile",
    "ListDir",
    "Grep",
    "Glob",
    "TodoWrite",
    "ToolSearch",
    "SpawnAgent",
    "TaskStatus",
];

/// 会话级权限引擎：模式 + 危险跳过开关 + 会话内 "always allow" 集合 + 规则引擎。
///
/// 权限模式：default / acceptEdits / bypassPermissions / plan。
/// `mode` 从共享 `SessionState` 实时读取，使 /plan、/mode 可运行时切换。
struct SessionPermissionEngine {
    state: SessionStateHandle,
    dangerously_skip: bool,
    always_allowed: Arc<Mutex<std::collections::HashSet<String>>>,
    rules: ava_harness::tools::RuleEngine,
}

impl SessionPermissionEngine {
    fn mode(&self) -> String {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).permission_mode.clone()
    }
}

impl PermissionEngine for SessionPermissionEngine {
    fn evaluate(&self, tool_name: &str, args: &Value, meta: &ToolMetadata) -> Decision {
        let mode = self.mode();
        if self.dangerously_skip || mode == "bypassPermissions" {
            return Decision { allowed: true, needs_user: false, reason: "bypassed".into() };
        }
        // 规则引擎优先：显式 allow / ask / deny 规则覆盖默认行为。
        if let Some(behavior) = self.rules.evaluate(tool_name, args) {
            return match behavior {
                ava_harness::tools::RuleBehavior::Allow => {
                    Decision { allowed: true, needs_user: false, reason: "rule: allow".into() }
                }
                ava_harness::tools::RuleBehavior::Ask => {
                    Decision { allowed: true, needs_user: true, reason: "rule: ask".into() }
                }
                ava_harness::tools::RuleBehavior::Deny => {
                    Decision { allowed: false, needs_user: false, reason: "rule: deny".into() }
                }
            };
        }
        // 会话内用户显式 "always allow" 的工具直接放行。
        if self
            .always_allowed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(tool_name)
        {
            return Decision { allowed: true, needs_user: false, reason: "always allowed".into() };
        }
        // 只读工具始终放行。
        if READONLY_TOOLS.contains(&tool_name) {
            return Decision { allowed: true, needs_user: false, reason: "readonly".into() };
        }
        match mode.as_str() {
            // acceptEdits：仅放行文件写工具，其余仍需审批。
            "acceptEdits" => {
                if meta.category == "file" {
                    Decision { allowed: true, needs_user: false, reason: "acceptEdits".into() }
                } else {
                    Decision { allowed: true, needs_user: true, reason: "requires approval".into() }
                }
            }
            // plan：只读阶段，写操作直接拒绝（不进审批）。
            "plan" => {
                Decision { allowed: false, needs_user: false, reason: "plan mode: read-only".into() }
            }
            _ => {
                // default：需审批的工具走审批，否则自动放行。
                if meta.requires_approval {
                    Decision { allowed: true, needs_user: true, reason: "requires approval".into() }
                } else {
                    Decision { allowed: true, needs_user: false, reason: "auto".into() }
                }
            }
        }
    }
}

/// 交互式审批器：在 REPL 中向用户展示工具调用并读取审批结果。
///
/// 支持 once（y）/ always（a，写入会话 always_allowed）/ deny（其它，默认拒绝）。
struct InteractiveApprover {
    always_allowed: Arc<Mutex<std::collections::HashSet<String>>>,
}

#[async_trait::async_trait]
impl Approver for InteractiveApprover {
    async fn approve(&self, request: &PermissionRequest) -> ApprovalOutcome {
        use std::io::{BufRead, Write};
        println!("\n[permission] 工具 `{}` 需要审批", request.tool_name);
        if !request.reason.is_empty() {
            println!("  原因: {}", request.reason);
        }
        if !request.arguments.is_null() && !request.arguments.as_object().is_some_and(serde_json::Map::is_empty) {
            println!("  参数: {}", request.arguments);
        }
        print!("  允许? [y=once / a=always / n=deny] (默认 deny): ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return ApprovalOutcome::Deny;
        }
        match line.trim().to_lowercase().as_str() {
            "y" | "yes" | "once" => ApprovalOutcome::Once,
            "a" | "always" | "always-tool" => {
                self.always_allowed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(request.tool_name.clone());
                println!("  → 已允许 `{}`（本次会话）", request.tool_name);
                ApprovalOutcome::AlwaysTool
            }
            _ => {
                println!("  → 已拒绝");
                ApprovalOutcome::Deny
            }
        }
    }

    async fn pre_approved(&self, request: &PermissionRequest) -> bool {
        self.always_allowed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&request.tool_name)
    }
}

/// 非交互审批器：默认拒绝所有需要审批的调用（非交互模式不静默放行）。
struct DenyApprover;
#[async_trait::async_trait]
impl Approver for DenyApprover {
    async fn approve(&self, _request: &PermissionRequest) -> ApprovalOutcome {
        ApprovalOutcome::Deny
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// CLI 最小宿主
// ══════════════════════════════════════════════════════════════════════════════

/// CLI 最小宿主：harness 上下文 + 循环配置 + LLM 流 + hooks 桥 + steering 队列
/// + transcript。REPL 与 slash 命令共享同一实例（`&mut` 独占）。
pub(crate) struct CliHost {
    pub(crate) context: AgentContext,
    pub(crate) config: LoopConfig,
    pub(crate) llm: Arc<dyn LlmStream>,
    pub(crate) hooks: Arc<HookBridge>,
    pub(crate) steering: Arc<steering::SteeringQueue>,
    pub(crate) transcript: Option<Arc<Mutex<Session>>>,
}

/// 审批门（harness `before_tool_call` 的权限/审批段）。
///
/// `evaluate` 决策 + `Approver` 交互审批；`metadata` 为装配期收集的工具元数据
/// 侧表（`tool_name → ToolMetadata`），对齐 server `ApprovalBridge`。
struct ApprovalGate {
    permissions: Arc<dyn PermissionEngine>,
    metadata: HashMap<String, ToolMetadata>,
    approver: Arc<dyn Approver>,
}

impl ApprovalGate {
    fn effective_metadata(&self, name: &str) -> ToolMetadata {
        self.metadata.get(name).cloned().unwrap_or_default()
    }

    /// 审批管线：`!allowed` → block；`needs_user` → 审批（Deny → block）。
    async fn handle(&self, call: &ToolCall) -> Option<BeforeToolCallResult> {
        let metadata = self.effective_metadata(&call.name);
        let decision = self.permissions.evaluate(&call.name, &call.arguments, &metadata);
        if !decision.allowed {
            return Some(BeforeToolCallResult {
                block: true,
                reason: Some(decision.reason),
                terminate: false,
            });
        }
        if !decision.needs_user {
            return None;
        }
        let request = PermissionRequest {
            tool_name: call.name.clone(),
            arguments: call.arguments.clone(),
            reason: decision.reason.clone(),
            tool_call_id: Some(call.id.clone()),
            source_agent_id: None,
            subject: None,
            suggest: None,
        };
        if self.approver.pre_approved(&request).await {
            return None;
        }
        match self.approver.approve(&request).await {
            ApprovalOutcome::Deny => Some(BeforeToolCallResult {
                block: true,
                reason: Some("denied by user".into()),
                terminate: false,
            }),
            _ => None,
        }
    }
}

/// hooks 桥：`ava_harness::hooks::HookRunner` → harness `LoopHooks`（精简自 server
/// `session_run/hooks.rs`）。覆盖 PreToolUse（阻断/终止）与 PostToolUse
/// （反馈注入），contexts 经 `transform_context` drain 注入并落盘。
struct HookBridge {
    runner: Option<Arc<ava_harness::hooks::HookRunner>>,
    transcript: Option<Arc<Mutex<Session>>>,
    /// PostToolUse 反馈 pending（请求前 drain 即清空）。
    pending: Mutex<Vec<String>>,
    /// 本 run 已注入的 contexts（run 内每请求重放，维持可见性）。
    injected: Mutex<Vec<String>>,
    /// PreToolUse prevent_continuation 已触发（批次内剩余调用短路）。
    terminated: AtomicBool,
}

/// PreToolUse 聚合决策。
#[derive(Default)]
struct PreToolHook {
    terminate: bool,
    terminate_reason: Option<String>,
    block: bool,
    block_reason: Option<String>,
}

impl HookBridge {
    /// PreToolUse 钩子（matcher = 工具名；payload = `{tool_name, tool_input}`）。
    async fn pre_tool_use(&self, call: &ToolCall) -> PreToolHook {
        if self.terminated.load(Ordering::SeqCst) {
            return PreToolHook { terminate: true, ..PreToolHook::default() };
        }
        let Some(runner) = &self.runner else {
            return PreToolHook::default();
        };
        let aggregated = runner
            .run(
                ava_harness::hooks::HookEvent::PreToolUse,
                Some(&call.name),
                ava_harness::hooks::hook_input(&call.name, &call.arguments),
            )
            .await;
        if aggregated.prevent_continuation {
            self.terminated.store(true, Ordering::SeqCst);
            return PreToolHook {
                terminate: true,
                terminate_reason: aggregated.stop_reason,
                ..PreToolHook::default()
            };
        }
        if aggregated.blocked() {
            return PreToolHook {
                block: true,
                block_reason: Some(aggregated.blocking_errors.join("; ")),
                ..PreToolHook::default()
            };
        }
        for ctx in aggregated.additional_contexts {
            self.push_pending(ctx);
        }
        PreToolHook::default()
    }

    /// UserPromptSubmit 钩子：blocking → Err（拒绝本轮）；contexts → 待注入。
    async fn user_prompt_submit(&self, prompt: &str) -> Result<(), String> {
        let Some(runner) = &self.runner else {
            return Ok(());
        };
        let aggregated = runner
            .run(
                ava_harness::hooks::HookEvent::UserPromptSubmit,
                None,
                json!({ "prompt": prompt }),
            )
            .await;
        if !aggregated.blocking_errors.is_empty() {
            return Err(aggregated.blocking_errors.join("\n"));
        }
        for ctx in aggregated.additional_contexts {
            self.push_pending(ctx);
        }
        Ok(())
    }

    /// PostToolUse / PostToolUseFailure：反馈与 contexts 推入 pending（不覆写结果）。
    fn after_hook(self: &Arc<Self>) -> AfterToolCall {
        let bridge = Arc::clone(self);
        Arc::new(move |input: AfterToolCallInput| {
            let bridge = Arc::clone(&bridge);
            Box::pin(async move {
                let Some(runner) = &bridge.runner else {
                    return None;
                };
                let event = if input.is_error {
                    ava_harness::hooks::HookEvent::PostToolUseFailure
                } else {
                    ava_harness::hooks::HookEvent::PostToolUse
                };
                let payload = if input.is_error {
                    ava_harness::hooks::post_tool_use_failure_input(
                        &input.tool_call.name,
                        &input.tool_call.arguments,
                        &content_text(&input.result.content),
                    )
                } else {
                    ava_harness::hooks::post_tool_use_input(
                        &input.tool_call.name,
                        &input.tool_call.arguments,
                        &input.result.details,
                    )
                };
                let aggregated = runner.run(event, Some(&input.tool_call.name), payload).await;
                let mut pending = bridge.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                pending.extend(aggregated.additional_contexts.iter().cloned());
                for error in &aggregated.blocking_errors {
                    pending.push(format!("Tool hook feedback: {error}"));
                }
                None
            }) as BoxFuture<'static, Option<AfterToolCallResult>>
        })
    }

    /// transform_context：drain pending 落盘 `append_user_meta` + injected 重放。
    fn transform(self: &Arc<Self>) -> TransformContext {
        let bridge = Arc::clone(self);
        Arc::new(move |messages| {
            let bridge = Arc::clone(&bridge);
            Box::pin(async move {
                let mut messages = messages;
                {
                    let drained: Vec<String> = std::mem::take(
                        &mut *bridge.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                    if !drained.is_empty() {
                        if let Some(transcript) = &bridge.transcript {
                            let mut session =
                                transcript.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            for text in &drained {
                                let _ = session.append_user_meta(&next_uuid(), text);
                            }
                        }
                        bridge
                            .injected
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .extend(drained);
                    }
                }
                for text in bridge.injected.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
                    messages.push(AgentMessage::user_text(text.clone()));
                }
                messages
            }) as BoxFuture<'static, Vec<AgentMessage>>
        })
    }

    fn push_pending(&self, text: String) {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(text);
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// Main
// ══════════════════════════════════════════════════════════════════════════════

#[tokio::main]
async fn main() {
    let args = CliArgs::parse();

    // ── 子命令分发 ──────────────────────────────────────────
    if let Some(cmd) = &args.command {
        let code = commands::dispatch(cmd);
        std::process::exit(code);
    }

    // ── 构建运行配置 ────────────────────────────────────────
    let config = CliConfig::from_args(args);

    // 启动期一次性迁移：旧哈希项目目录 → dsh 式可读键（幂等；已知工作区
    // 取 CLI 当前 workspace 与 active_workspace.json）。
    {
        let mut known = vec![config.workspace.to_string_lossy().to_string()];
        let active_ws_file = config.data_dir.join("active_workspace.json");
        if let Ok(raw) = std::fs::read_to_string(&active_ws_file) {
            // 容忍历史文件可能携带的 UTF-8 BOM。
            let raw = raw.trim_start_matches('\u{feff}');
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.trim()) {
                if let Some(ws) = value.as_str() {
                    known.push(ws.to_string());
                }
            }
        }
        match ava_harness::transcript::migration::migrate_legacy_project_dirs(&config.data_dir, &known) {
            Ok(records) if !records.is_empty() => {
                eprintln!("[migrate] 项目目录迁移: {} 条记录", records.len());
            }
            Ok(_) => {}
            Err(e) => eprintln!("[migrate] 项目目录迁移失败: {e}"),
        }
    }

    if config.debug || config.verbose {
        eprintln!("[debug] 模式: {}", config.model);
        eprintln!("[debug] base_url: {}", config.base_url);
        eprintln!("[debug] workspace: {}", config.workspace.display());
        eprintln!("[debug] data_dir: {}", config.data_dir.display());
        eprintln!("[debug] max_turns: {:?}", config.max_turns);
        eprintln!("[debug] max_tokens: {}", config.max_tokens);
        eprintln!("[debug] output_format: {}", config.output_format);
        eprintln!("[debug] print: {}", config.print);
        eprintln!("[debug] resume: {}", config.resume);
        if let Some(ref sid) = config.resume_session_id {
            eprintln!("[debug] resume_session_id: {sid}");
        }
        eprintln!("[debug] fork_session: {}", config.fork_session);
        eprintln!("[debug] permission_mode: {:?}", config.permission_mode);
        eprintln!("[debug] dangerously_skip_permissions: {}", config.dangerously_skip_permissions);
        if let Some(ref t) = config.tools {
            eprintln!("[debug] tools: {t}");
        }
        if let Some(ref t) = config.allowed_tools {
            eprintln!("[debug] allowed_tools: {t}");
        }
        if let Some(ref t) = config.disallowed_tools {
            eprintln!("[debug] disallowed_tools: {t}");
        }
    }

    if let Err(text) = run_engine(&config).await {
        eprintln!("\n[error] {text}");
        std::process::exit(1);
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// Harness host runner
// ══════════════════════════════════════════════════════════════════════════════

async fn run_engine(config: &CliConfig) -> Result<(), String> {
    std::fs::create_dir_all(&config.workspace).map_err(|e| e.to_string())?;

    let provider: Arc<dyn Provider> = Arc::new(OpenAiClient::new(
        OpenAiConfig::new(&config.base_url, Some(config.api_key.clone())),
    ));

    // ── 工具构建与过滤 ──────────────────────────────────────
    let ws = Arc::new(Workspace::new(&config.workspace));
    let task_registry = Arc::new(TaskRegistry::new());
    // 技能加载器：扫描 `.ava/skills` 与 `<data_dir>/skills`（渐进式披露）。
    let skill_loader: Arc<Mutex<ava_harness::skills::SkillLoader>> = Arc::new(Mutex::new(
        ava_harness::skills::SkillLoader::new(vec![
            config.workspace.join(".ava").join("skills"),
            config.data_dir.join("skills"),
        ]),
    ));
    // ── 权限引擎 ────────────────────────────────────────────
    let is_print = config.print;
    let perm_mode = config.permission_mode.clone().unwrap_or_else(|| "default".to_string());
    // 会话级可变状态：/plan、/mode、/fast 等运行时切换的共享句柄。
    let session_state: SessionStateHandle = Arc::new(Mutex::new(SessionState {
        permission_mode: perm_mode,
        ..Default::default()
    }));
    let always_allowed: Arc<Mutex<std::collections::HashSet<String>>> =
        Arc::new(Mutex::new(std::collections::HashSet::new()));
    let permissions: Arc<dyn PermissionEngine> = Arc::new(SessionPermissionEngine {
        state: Arc::clone(&session_state),
        dangerously_skip: config.dangerously_skip_permissions,
        always_allowed: Arc::clone(&always_allowed),
        rules: {
            let mut r = ava_harness::tools::RuleEngine::new();
            r.add_parsed(config.permission_rules.clone());
            r
        },
    });

    // 交互式审批器（REPL）与非交互审批器（默认拒绝）择一注入。
    let approver: Arc<dyn Approver> = if is_print {
        Arc::new(DenyApprover)
    } else {
        Arc::new(InteractiveApprover { always_allowed: Arc::clone(&always_allowed) })
    };

    // ── 会话持久化（先于工具装配：TodoWrite 的持久化路径依赖会话 id）──
    // --no-session-persistence：不写入会话文件；todo 落临时目录。
    let (transcript, todo_store, messages) = if config.no_session_persistence {
        (None, std::env::temp_dir().join(format!("ava-cli-todos-{}.json", std::process::id())), Vec::new())
    } else {
        let store = SessionStore::new(&config.data_dir, &config.workspace).map_err(|e| e.to_string())?;
        let session = create_session(&store, config)?;
        eprintln!("会话: {} -> {}", session.session_id, session.path.display());
        let todo_store = store.store_dir.join("todos").join(format!("{}.json", session.session_id));
        // 历史水合：--resume / --continue 时从 transcript 恢复上下文。
        let messages = hydrate_messages(&session);
        (Some(Arc::new(Mutex::new(session))), todo_store, messages)
    };

    // 发现集播种（设计 §4 P2，对齐 server `collect_discovered_from_history`）：
    // 历史 transcript 中所有 ToolResult.added_tool_names 并集 → 场景直出集，
    // resume 后已发现工具不再依赖重复搜索。
    let discovered: std::collections::HashSet<String> = messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(t) => Some(t.added_tool_names.to_vec()),
            _ => None,
        })
        .flatten()
        .collect();

    // 钩子会话上下文（基础字段；CLI 本地即受信）。
    let hook_session_ctx = ava_harness::hooks::HookSessionContext {
        session_id: transcript
            .as_ref()
            .map(|t| t.lock().unwrap_or_else(std::sync::PoisonError::into_inner).session_id.clone())
            .unwrap_or_default(),
        transcript_path: transcript
            .as_ref()
            .map(|t| t.lock().unwrap_or_else(std::sync::PoisonError::into_inner).path.display().to_string())
            .unwrap_or_default(),
        cwd: config.workspace.display().to_string(),
        permission_mode: config.permission_mode.clone(),
        agent_id: None,
        agent_type: None,
        trusted: true,
    };

    let all_tools = build_tools(
        Arc::clone(&provider),
        Arc::clone(&task_registry),
        Arc::clone(&ws),
        &config.model,
        config.max_tokens,
        &config.data_dir,
        Arc::clone(&skill_loader),
        todo_store,
        &discovered,
    )
    .await;
    let filtered = filter_tools(all_tools, config);
    // added_tool_names 解析表（设计 §4 P2）：基于**过滤后**工具面构建——
    // --tools/--allowed-tools/--disallowed-tools 同步约束发现回注（未知名忽略）。
    let tool_lookup: HashMap<String, Arc<dyn AgentTool>> =
        filtered.iter().map(|t| (t.definition().name, Arc::clone(t))).collect();
    // 工具元数据侧表（审批门使用）。
    let metadata: HashMap<String, ToolMetadata> = filtered
        .iter()
        .map(|t| {
            let def = t.definition();
            (def.name, t.metadata())
        })
        .collect();
    let tools = filtered;
    eprintln!("已注册 {} 个工具", tools.len());

    // ── 系统提示词 ──────────────────────────────────────────
    // default = 内置默认（静态段），custom = --system-prompt，append = --append-system-prompt，
    // 技能目录作为缓存分节，记忆入口作为缓存分节，环境信息作为动态（uncached）分节。
    let mut prompt_builder = SystemPromptBuilder::new().with_default(default_system_prompt());
    if let Some(ref sys) = config.system_prompt {
        prompt_builder = prompt_builder.with_custom(sys.clone());
    }
    if let Some(ref append) = config.append_system_prompt {
        prompt_builder = prompt_builder.with_append(append.clone());
    }
    // 渐进式披露：将技能目录（name + description）作为缓存分节注入。
    {
        let loader = skill_loader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let catalog = ava_harness::skills::skill_catalog_text(&loader.catalog(), None);
        if !catalog.is_empty() {
            prompt_builder = prompt_builder.with_section(
                SystemPromptSection::cached("skills", move || Some(catalog.clone())),
            );
        }
    }
    // 记忆分节：记忆入口 MEMORY.md 注入（入口文本作为缓存分节，条目检索
    // 经 Memory 工具按需进行）。
    if let Ok(mem_paths) = ava_harness::memory::MemoryPaths::resolve(&config.data_dir, &config.workspace, None) {
        if let Ok(entry) = std::fs::read_to_string(mem_paths.entrypoint()) {
            if !entry.trim().is_empty() {
                prompt_builder = prompt_builder.with_section(
                    SystemPromptSection::cached("memory", move || Some(entry.clone())),
                );
            }
        }
    }
    // 环境信息（动态段）：每轮重算。
    {
        let ws_root = config.workspace.clone();
        let model = config.model.clone();
        prompt_builder = prompt_builder.with_section(SystemPromptSection::uncached(
            "environment",
            // 模板与变量注册静态自洽（environment_vars 注册的即模板引用集），
            // 错误路径不可达；闭包签名约束为 Option。
            move || environment_section(&ws_root.to_string_lossy(), &model).ok(),
        ));
    }

    // 主线程 Agent：`--agent <agent_type>` 时从 Agent 目录解析，其 system_prompt
    // 作为优先级 1 的主提示词（替换 default/custom）。
    if let Some(agent_type) = config.agent.as_deref() {
        let mut ac = AgentCatalog::new();
        ac.register_all(builtin_agents());
        let agents_dir = config.workspace.join(".ava").join("agents");
        let (agents_md, _) = load_agents_from_dir(&agents_dir, AgentSource::Project);
        let (agents_json, _) = load_agents_from_json(&agents_dir, AgentSource::Project);
        ac.register_all(agents_md);
        ac.register_all(agents_json);
        if let Some(def) = ac.get(agent_type) {
            prompt_builder = prompt_builder.with_agent(def.system_prompt.clone());
            eprintln!("主线程 Agent: {agent_type}");
        } else {
            eprintln!("[warn] 未找到主线程 Agent: {agent_type}");
        }
    }

    // ── 循环配置 ────────────────────────────────────────────
    let mut loop_config = LoopConfig::new(config.model.clone(), cli_convert_to_llm());
    loop_config.max_tokens = config.max_tokens;
    loop_config.max_tool_steps = config.max_turns;
    loop_config.temperature = config.temperature;
    // 思考控制（对齐 dsh）：CLI 开关/强度档位覆盖模型默认；矛盾组合
    // （thinking=off + effort≠off）由 provider 渲染层 fail-loud 报错。
    loop_config.thinking = config.thinking.as_deref().map(|v| ThinkingConfig {
        kind: if v == "on" { ThinkingKind::Enabled } else { ThinkingKind::Disabled },
    });
    loop_config.reasoning_effort = config.reasoning_effort.as_deref().map(|v| match v {
        "low" => ReasoningEffort::Low,
        "max" => ReasoningEffort::Max,
        _ => ReasoningEffort::High,
    });
    // added_tool_names 宿主解析（§5.4/§9）：按名查工具面（未知名忽略），runner
    // 在工具批次落定后去重追加进 context.tools（对齐 pi/claude-code 语义）。
    loop_config.hooks.resolve_added_tools = Some(Arc::new(move |names: &[String]| {
        names.iter().filter_map(|n| tool_lookup.get(n).cloned()).collect()
    }));

    // hooks 桥（非 bare 模式加载多来源 hooks 配置，同原装配）。
    let hook_runner = if config.bare {
        None
    } else {
        Some(Arc::new(build_hook_runner(config, &hook_session_ctx, &skill_loader)))
    };
    let hook_bridge = Arc::new(HookBridge {
        runner: hook_runner,
        transcript: transcript.clone(),
        pending: Mutex::new(Vec::new()),
        injected: Mutex::new(Vec::new()),
        terminated: AtomicBool::new(false),
    });
    // 审批门（权限引擎 + 交互审批 + 元数据侧表）与 PreToolUse 组合。
    let gate = Arc::new(ApprovalGate {
        permissions: Arc::clone(&permissions),
        metadata,
        approver: Arc::clone(&approver),
    });
    {
        let gate = Arc::clone(&gate);
        let bridge = Arc::clone(&hook_bridge);
        loop_config.hooks.before_tool_call = Some(Arc::new(move |input: BeforeToolCallInput| {
            let gate = Arc::clone(&gate);
            let bridge = Arc::clone(&bridge);
            Box::pin(async move {
                let pre = bridge.pre_tool_use(&input.tool_call).await;
                if pre.terminate {
                    let reason = match pre.terminate_reason {
                        Some(r) if !r.is_empty() => {
                            format!("Turn stopped by PreToolUse hook: {r}")
                        }
                        _ => "Turn stopped by PreToolUse hook (continuation prevented).".to_string(),
                    };
                    return Some(BeforeToolCallResult {
                        block: true,
                        reason: Some(reason),
                        terminate: true,
                    });
                }
                if pre.block {
                    return Some(BeforeToolCallResult {
                        block: true,
                        reason: pre.block_reason,
                        terminate: false,
                    });
                }
                gate.handle(&input.tool_call).await
            }) as BoxFuture<'static, Option<BeforeToolCallResult>>
        }));
    }
    loop_config.hooks.transform_context = Some(hook_bridge.transform());
    loop_config.hooks.after_tool_call = Some(hook_bridge.after_hook());

    // steering 插话队列：cli 持有队列本体（`/review` / `/security-review` 本地
    // prompt 命令入队），每 step 边界经 prepare_step 钩子拉取注入。
    let steering_queue = Arc::new(steering::SteeringQueue::new());
    loop_config.hooks.prepare_step = Some(steering::SteeringQueue::steering_source(&steering_queue));

    // skill-learning 会话观察者（env opt-in 时经事件 sink 注入，见 skill_observer.rs）。
    let observer = skill_observer::observer_for(&config.workspace);
    let session_id_for_observer = transcript
        .as_ref()
        .map(|t| t.lock().unwrap_or_else(std::sync::PoisonError::into_inner).session_id.clone())
        .unwrap_or_else(|| "cli".to_string());
    let turn_counter = Arc::new(AtomicU64::new(0));

    let mut host = CliHost {
        context: AgentContext {
            system_prompt: prompt_builder.build(),
            messages,
            tools,
        },
        config: loop_config,
        llm: Arc::new(ProviderLlmStream::new(Arc::clone(&provider))),
        hooks: hook_bridge,
        steering: steering_queue,
        transcript,
    };

    // ── 执行 ────────────────────────────────────────────────
    let prompt = config.prompt.clone();

    if is_print {
        // 非交互 print 模式
        if let Some(ref p) = prompt {
            run_print(&mut host, p, &config.output_format, config).await;
        } else {
            // stdin pipe
            let mut input = String::new();
            for line in std::io::stdin().lines() {
                match line {
                    Ok(l) => input.push_str(&l),
                    Err(_) => break,
                }
            }
            if !input.trim().is_empty() {
                run_print(&mut host, &input, &config.output_format, config).await;
            }
        }
    } else if let Some(p) = prompt {
        // REPL 模式，以 prompt 作为首条消息
        run_turn(&mut host, &p, &session_state, &observer, &session_id_for_observer, &turn_counter).await;
        repl(&mut host, config, Arc::clone(&session_state), &observer, &session_id_for_observer, &turn_counter).await;
    } else {
        repl(&mut host, config, Arc::clone(&session_state), &observer, &session_id_for_observer, &turn_counter).await;
    }

    Ok(())
}

/// 多来源 hooks 配置加载（用户级 + 项目级 + 工作区 settings + 智能体/技能
/// frontmatter），与原装配逻辑一致。
fn build_hook_runner(
    config: &CliConfig,
    ctx: &ava_harness::hooks::HookSessionContext,
    skill_loader: &Arc<Mutex<ava_harness::skills::SkillLoader>>,
) -> ava_harness::hooks::HookRunner {
    let settings_path = crate::config::SavedSettings::path_for(&config.data_dir, &config.workspace);
    let user_settings = config.data_dir.join("settings.json");
    let project_settings = config.workspace.join(".claude").join("settings.json");
    let mut settings_config = ava_harness::hooks::HookRunner::load_merged_from_files(
        &[&user_settings, &project_settings, &settings_path],
        &config.workspace,
    )
    .config_snapshot()
    .clone();
    // 智能体 frontmatter hooks（`.ava/agents` 下 `*.md` / `*.json`）。
    let agents_dir = config.workspace.join(".ava").join("agents");
    let (agents_md, _) = load_agents_from_dir(&agents_dir, AgentSource::Project);
    let (agents_json, _) = load_agents_from_json(&agents_dir, AgentSource::Project);
    let agent_config =
        ava_harness::hooks::merge_configs(agents_md.into_iter().chain(agents_json).map(|d| d.hooks));
    // 技能 frontmatter hooks（禁用技能不生效，与 Skill 工具 allow_gate 同语义）。
    let disabled = ava_harness::skills::SkillStore::new(
        config.data_dir.join("skills"),
        config.data_dir.join("skills-settings.json"),
    )
    .disabled_names();
    let skill_config = skill_loader
        .lock()
        .map(|l| {
            ava_harness::hooks::merge_configs(
                l.names()
                    .into_iter()
                    .filter(|n| !disabled.contains(n))
                    .filter_map(|n| l.get(&n).map(|s| s.hooks.clone())),
            )
        })
        .unwrap_or_default();
    for cfg in [agent_config, skill_config] {
        settings_config = ava_harness::hooks::merge_configs([settings_config, cfg]);
    }
    ava_harness::hooks::HookRunner::new(settings_config, &config.workspace).with_session_ctx(ctx.clone())
}

// ══════════════════════════════════════════════════════════════════════════════
// Session creation
// ══════════════════════════════════════════════════════════════════════════════

fn create_session(store: &SessionStore, config: &CliConfig) -> Result<Session, String> {
    // --session-id 显式指定
    if let Some(ref sid) = config.session_id {
        let session = store.load(sid).map_err(|e| format!("加载会话 {sid} 失败: {e}"))?;
        // 若 fork，则基于已有会话内容创建新会话文件
        if config.fork_session {
            let mut new_session = Session::start(&store.store_dir, &store.workspace_root)
                .map_err(|e| e.to_string())?;
            for item in &session.items {
                new_session.append(item.clone()).map_err(|e: ava_harness::transcript::TranscriptError| e.to_string())?;
            }
            return Ok(new_session);
        }
        return Ok(session);
    }

    // --resume [sessionId]
    if let Some(ref sid) = config.resume_session_id {
        let session = store.load(sid).map_err(|e| format!("加载会话 {sid} 失败: {e}"))?;
        if config.fork_session {
            let mut new_session = Session::start(&store.store_dir, &store.workspace_root)
                .map_err(|e| e.to_string())?;
            for item in &session.items {
                new_session.append(item.clone()).map_err(|e: ava_harness::transcript::TranscriptError| e.to_string())?;
            }
            return Ok(new_session);
        }
        return Ok(session);
    }

    // --continue / --resume（无 sessionId）
    if config.resume {
        // 如果是最新会话且 fork
        if config.fork_session {
            let latest = store.latest().map_err(|e| e.to_string())?;
            if let Some(session) = latest {
                let mut new_session = Session::start(&store.store_dir, &store.workspace_root)
                    .map_err(|e| e.to_string())?;
                for item in &session.items {
                    new_session.append(item.clone()).map_err(|e: ava_harness::transcript::TranscriptError| e.to_string())?;
                }
                return Ok(new_session);
            }
        }
        return store
            .latest()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "没有可恢复的会话（--continue / --resume）".to_string());
    }

    // 新会话（fork 但没有源会话，相当于新建）
    Session::start(&store.store_dir, &store.workspace_root).map_err(|e| e.to_string())
}

// ══════════════════════════════════════════════════════════════════════════════
// History hydration & transcript append
// ══════════════════════════════════════════════════════════════════════════════

/// 从 transcript items 水合 harness 消息历史（跳过 meta 与 notice item）。
fn hydrate_messages(session: &Session) -> Vec<AgentMessage> {
    session
        .items
        .iter()
        .filter(|item| item.is_meta != Some(true))
        .filter_map(|item| {
            let msg = item.message.as_ref()?;
            let blocks: Vec<ContentBlock> = msg
                .content
                .iter()
                .filter_map(|b| match b {
                    ava_harness::transcript::TranscriptBlock::Text { text } => {
                        Some(ContentBlock::Text { text: text.clone() })
                    }
                    ava_harness::transcript::TranscriptBlock::Thinking { thinking } => {
                        Some(ContentBlock::Thinking { thinking: thinking.clone() })
                    }
                    ava_harness::transcript::TranscriptBlock::ToolUse { id, name, input } => {
                        Some(ContentBlock::ToolUse {
                            id: id.clone(),
                            name: name.clone(),
                            input: input.clone(),
                        })
                    }
                    ava_harness::transcript::TranscriptBlock::ToolResult { content, .. } => {
                        Some(ContentBlock::Text { text: content.clone() })
                    }
                    _ => None,
                })
                .collect();
            match msg.role {
                ava_harness::transcript::TranscriptRole::User => {
                    let input_blocks: Vec<InputContentBlock> = msg
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            ava_harness::transcript::TranscriptBlock::Text { text } => {
                                Some(InputContentBlock::Text { text: text.clone() })
                            }
                            ava_harness::transcript::TranscriptBlock::Attachment { .. } => None,
                            _ => None,
                        })
                        .collect();
                    Some(AgentMessage::User(ava_harness::message::UserMessage {
                        content: input_blocks,
                        meta: false,
                        queue_id: None,
                    }))
                }
                ava_harness::transcript::TranscriptRole::Assistant => {
                    Some(AgentMessage::Assistant(AssistantMessage {
                        content: blocks,
                        stop_reason: ava_harness::message::StopReason::EndTurn,
                        ..AssistantMessage::empty("resume")
                    }))
                }
                ava_harness::transcript::TranscriptRole::Tool => {
                    // transcript Tool role 每条只持一个 ToolResult 块。
                    msg.content.iter().find_map(|b| match b {
                        ava_harness::transcript::TranscriptBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                            ..
                        } => Some(AgentMessage::ToolResult(ToolResultMessage {
                            tool_call_id: tool_use_id.clone(),
                            tool_name: String::new(),
                            content: vec![ContentBlock::Text { text: content.clone() }],
                            details: Value::Null,
                            is_error: *is_error,
                            added_tool_names: Vec::new(),
                        })),
                        _ => None,
                    })
                }
                ava_harness::transcript::TranscriptRole::Notice => None,
            }
        })
        .collect()
}

/// 将本轮 run 产物落盘 transcript：user 输入 + 全部新消息。
fn append_transcript(
    transcript: &Option<Arc<Mutex<Session>>>,
    user_prompt: &str,
    messages: &[AgentMessage],
) {
    let Some(transcript) = transcript else {
        return;
    };
    let mut session = transcript.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = session.append_user(&next_uuid(), user_prompt);
    for message in messages {
        match message {
            AgentMessage::User(u) => {
                let text = u
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        InputContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let _ = session.append_user(&next_uuid(), &text);
            }
            AgentMessage::Assistant(a) => {
                let thinking = a
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Thinking { thinking } => Some(thinking.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let text = assistant_text(&a.content);
                let tool_calls: Vec<(String, String, Value)> = a
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolUse { id, name, input } => {
                            Some((id.clone(), name.clone(), input.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                let _ = session.append_assistant(&next_uuid(), &text, &thinking, &tool_calls);
            }
            AgentMessage::ToolResult(t) => {
                let output = content_text(&t.content);
                let images: Vec<String> = t
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Image { image_url } => Some(image_url.clone()),
                        _ => None,
                    })
                    .collect();
                let _ = session.append_tool_result_with_images(
                    &next_uuid(),
                    &t.tool_call_id,
                    &t.tool_name,
                    output,
                    images,
                    t.is_error,
                    t.added_tool_names.clone(),
                    None,
                );
            }
            _ => {}
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// Tool filtering
// ══════════════════════════════════════════════════════════════════════════════

/// 根据 --tools / --allowed-tools / --disallowed-tools 过滤工具列表。
fn filter_tools(tools: Vec<Arc<dyn AgentTool>>, config: &CliConfig) -> Vec<Arc<dyn AgentTool>> {
    // 解析逗号/空格分隔的集合
    fn parse_set(s: &str) -> Vec<String> {
        s.split([',', ' '])
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && t != "default")
            .collect()
    }

    // --tools 完全控制
    if let Some(ref tools_str) = config.tools {
        let names = parse_set(tools_str);
        if names.is_empty() {
            // --tools "" 禁用所有
            return Vec::new();
        }
        // --tools "default" 保留所有，但其它值严格过滤
        let keep: std::collections::HashSet<String> = names.into_iter().collect();
        return tools.into_iter().filter(|t| keep.contains(t.definition().name.as_str())).collect();
    }

    // --allowed-tools 白名单
    let mut result: Vec<Arc<dyn AgentTool>> = if let Some(ref allow) = config.allowed_tools {
        let allow_set: std::collections::HashSet<String> = parse_set(allow).into_iter().collect();
        if allow_set.is_empty() {
            tools
        } else {
            tools.into_iter().filter(|t| allow_set.contains(t.definition().name.as_str())).collect()
        }
    } else {
        tools
    };

    // --disallowed-tools 黑名单
    if let Some(ref deny) = config.disallowed_tools {
        let deny_set: std::collections::HashSet<String> = parse_set(deny).into_iter().collect();
        result.retain(|t| !deny_set.contains(t.definition().name.as_str()));
    }

    result
}

// ══════════════════════════════════════════════════════════════════════════════
// Tool assembly
// ══════════════════════════════════════════════════════════════════════════════

/// 原生工具面（T1 四件套 + T2 索引/待办）。
fn native_tools(ws: &Arc<Workspace>, todo_store: &std::path::Path) -> Vec<Arc<dyn AgentTool>> {
    let mut native = ava_toolkit::native_core_tools(Arc::clone(ws), None);
    native.extend(ava_toolkit::native_search_tools(Arc::clone(ws)));
    native.push(ava_toolkit::native_todo_tool(todo_store.to_path_buf(), None));
    native
}

/// 参数均为不同域的句柄，具名且语义自明，打包结构体反而增加一层间接。
///
/// P2 语料全量化（设计 §4）：元工具三件（ToolSearch/ExecuteDeferredTool/
/// ToolSuggest）在**全部**工具收集完成后注册，语料 = 全量工具面（修正历史
/// 「仅 builtin+native」失真）；`discovered` 为历史水合播种的已发现工具名
/// （场景直出集，resume 后不再重复出现在搜索结果）。
#[allow(clippy::too_many_arguments)]
async fn build_tools(
    provider: Arc<dyn Provider>,
    task_registry: Arc<TaskRegistry>,
    ws: Arc<Workspace>,
    model: &str,
    max_tokens: u32,
    data_dir: &std::path::Path,
    skill_loader: Arc<Mutex<ava_harness::skills::SkillLoader>>,
    todo_store: std::path::PathBuf,
    discovered: &std::collections::HashSet<String>,
) -> Vec<Arc<dyn AgentTool>> {
    let native = native_tools(&ws, &todo_store);
    let mut tools: Vec<Arc<dyn AgentTool>> =
        builtin_tools(Arc::clone(&ws), ava_toolkit::jobs::SessionId::new("default"));
    tools.extend(native);

    // 子 Agent 的 todo 清单与主会话隔离，落同目录 `subagents.json`。
    let sub_todo_store = todo_store
        .parent()
        .map(|dir| dir.join("subagents.json"))
        .unwrap_or_else(|| todo_store.clone());

    // 技能门控：`AllowGate` 返回**允许**的技能名白名单（工具内 `contains` = 可执行）。
    // 由 SkillStore 实时咨询禁用列表，从 loader 全量减去禁用项得到白名单。
    let skill_store = ava_harness::skills::SkillStore::new(
        data_dir.join("skills"),
        data_dir.join("skills-settings.json"),
    );
    let gate: ava_harness::skills::AllowGate = {
        let store = Arc::new(skill_store);
        let loader = Arc::clone(&skill_loader);
        Some(Arc::new(move || {
            let disabled = store.disabled_names();
            let l = loader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            l.names().into_iter().filter(|n| !disabled.contains(n)).collect()
        }))
    };

    // worktree 管理器：绑定到工作区根，供 enter/ExitWorktree 工具使用。
    // 非 git 仓库：跳过 worktree 及依赖 agent 目录/注册中心的下游工具段（历史
    // 早退语义改为布尔门控——语料构建必须走完，元工具才能覆盖全量工具面）。
    let worktree_ok = match ava_worktree::WorktreeManager::discover(ws.primary()).await {
        Ok(m) => {
            tools.extend(ava_toolkit::worktree_tools::worktree_tools(Arc::new(m)));
            true
        }
        Err(_) => {
            eprintln!("[warn] 工作区不是 git 仓库，worktree 功能不可用");
            false
        }
    };

    if worktree_ok {
        // 多智能体管理：智能体目录（按 agent_type 分派）+ 智能体注册中心 + 消息总线。
        let mut catalog = AgentCatalog::new();
        catalog.register_all(builtin_agents());
        // 加载项目级自定义智能体（`.ava/agents/*.md|*.json`）。
        let agents_dir = ws.primary().join(".ava").join("agents");
        let (project_agents_md, failed_md) = load_agents_from_dir(&agents_dir, AgentSource::Project);
        let (project_agents_json, failed_json) =
            load_agents_from_json(&agents_dir, AgentSource::Project);
        for f in failed_md.iter().chain(failed_json.iter()) {
            eprintln!("[warn] 加载智能体失败: {f}");
        }
        catalog.register_all(project_agents_md);
        catalog.register_all(project_agents_json);
        let catalog = Arc::new(catalog);
        // 默认限额：并发 8 个子智能体、spawn 深度 3（防线须真实生效，否则仅有骨架）。
        let agent_registry: Arc<ava_harness::agents::AgentRegistry> = Arc::new(
            ava_harness::agents::AgentRegistry::new()
                .with_limits(/*max_concurrent*/ Some(8), /*max_depth*/ Some(3)),
        );
        // 注入全局智能体注册中心，供 `/agents` 斜杠命令观察/取消。
        crate::slash::set_agent_registry(Arc::clone(&agent_registry));
        let bus: Arc<MessageBus> = Arc::new(MessageBus::new());

        // 子代理宿主：harness 最小实现（builtin 工具面子集 + 子 run_agent_loop；
        // fully-trusted 运行，worktree 隔离与权限桥接在最小宿主下不提供）。
        let host: Arc<dyn SubAgentHost> = Arc::new(CliSubAgentHost {
            provider: Arc::clone(&provider),
            model: model.to_string(),
            max_tokens,
            ws: Arc::clone(&ws),
            todo_store: sub_todo_store,
            catalog: Arc::clone(&catalog),
        });
        // 技能工具：单个 Skill 工具（按名执行技能）。
        tools.extend(ava_harness::skills::skill_tools(skill_loader, gate, Some(Arc::clone(&host))));
        // 目录快照注入 SpawnAgent：subagentType 描述动态列出内置 + 项目自定义类型。
        tools.extend(ava_toolkit::agent_tools_with_notify(
            host.clone(),
            task_registry,
            Arc::clone(&agent_registry),
            "main",
            None,
            Some(catalog),
        ));
        // 多智能体协作工具（Teammate / TeamStatus / SendMessage / Inbox）。
        let team_name = "default";
        let agent_id = "main";
        tools.extend(ava_harness::agents::multi_agent_tools(
            host,
            agent_registry,
            bus,
            team_name,
            agent_id,
        ));
        // A2A 跨实例协作工具（A2aSendMessage）：实例注册表来自环境变量 AVA_A2A_INSTANCES
        // （JSON 对象，name → AgentCard URL），例如：
        //   {"alpha":"http://127.0.0.1:8899/.well-known/agent-card.json"}
        let a2a_instances: std::collections::HashMap<String, String> =
            std::env::var("AVA_A2A_INSTANCES")
                .ok()
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default();
        let a2a_token = std::env::var("AVA_A2A_TOKEN").ok();
        let a2a_client = ava_a2a::A2aClient::new(a2a_token);
        tools.extend(ava_toolkit::a2a_tools(a2a_client, Arc::new(a2a_instances)));
    }

    // 元工具三件（设计 §4 P2）：语料 = 全量工具面；历史 discovered 名单作为
    // 场景直出集（`Registry::is_direct` 放行，resume 后不重复出现在搜索结果）。
    let corpus: Arc<dyn ToolRegistry> =
        Arc::new(Registry::new(tools.clone()).with_scenario_tools(discovered.iter().cloned()));
    tools.push(Arc::new(ToolSearch::new(Arc::clone(&corpus))));
    tools.push(Arc::new(ExecuteDeferredTool::new(Arc::clone(&corpus))));
    tools.push(Arc::new(ToolSuggest::new(corpus)));
    tools
}

fn subtools_for_agent(ws: Arc<Workspace>, todo_store: std::path::PathBuf) -> Vec<Arc<dyn AgentTool>> {
    let native = native_tools(&ws, &todo_store);
    let base: Arc<dyn ToolRegistry> = Arc::new(Registry::new({
        let mut all = builtin_tools(Arc::clone(&ws), ava_toolkit::jobs::SessionId::new("default"));
        all.extend(native.iter().cloned());
        all
    }));
    let mut tools: Vec<Arc<dyn AgentTool>> =
        builtin_tools(Arc::clone(&ws), ava_toolkit::jobs::SessionId::new("default"));
    tools.extend(native);
    // 元工具三件（设计 §4 P2）：子代理同样具备发现-执行闭环，语料 = builtin+native。
    tools.push(Arc::new(ToolSearch::new(Arc::clone(&base))));
    tools.push(Arc::new(ExecuteDeferredTool::new(Arc::clone(&base))));
    tools.push(Arc::new(ToolSuggest::new(base)));
    tools
}

/// harness 最小子代理宿主：解析 agent_type 系统提示词 → builtin 工具子集 →
/// 子 `run_agent_loop` → 聚合文本为 [`SubAgentResult`]。
struct CliSubAgentHost {
    provider: Arc<dyn Provider>,
    model: String,
    max_tokens: u32,
    ws: Arc<Workspace>,
    todo_store: std::path::PathBuf,
    catalog: Arc<AgentCatalog>,
}

impl SubAgentHost for CliSubAgentHost {
    fn run<'a>(
        &'a self,
        prompt: &'a str,
        opts: SubAgentOptions,
        on_progress: Option<SubAgentProgressFn>,
    ) -> Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        Box::pin(async move {
            // 系统提示词：显式覆盖 > agent_type 分派 > 内置默认；环境分节动态重算。
            let system_prompt = match opts.system_prompt {
                Some(p) => p,
                None => {
                    let mut builder = SystemPromptBuilder::new().with_default(default_system_prompt());
                    if let Some(agent_type) = &opts.agent_type {
                        if let Some(def) = self.catalog.get(agent_type) {
                            builder = builder.with_agent(def.system_prompt.clone());
                        }
                    }
                    let ws_root = self.ws.primary().display().to_string();
                    let model = self.model.clone();
                    builder
                        .with_section(SystemPromptSection::uncached("environment", move || {
                            environment_section(&ws_root, &model).ok()
                        }))
                        .build()
                        .unwrap_or_else(default_system_prompt)
                }
            };
            // 子工具面：builtin 子集 + 元工具三件（发现-执行闭环）。
            let tools: Vec<Arc<dyn AgentTool>> =
                subtools_for_agent(Arc::clone(&self.ws), self.todo_store.clone());
            // added_tool_names 解析（设计 §4 P2）：按名查本工具面，子代理同样
            // 支持发现回注直调。
            let tool_lookup: HashMap<String, Arc<dyn AgentTool>> =
                tools.iter().map(|t| (t.definition().name, Arc::clone(t))).collect();
            let model = opts.model.unwrap_or_else(|| self.model.clone());
            let mut config = LoopConfig::new(model.clone(), cli_convert_to_llm());
            config.max_tokens = opts.max_tokens.unwrap_or(self.max_tokens);
            config.max_tool_steps = opts.max_turns;
            config.hooks.resolve_added_tools = Some(Arc::new(move |names: &[String]| {
                names.iter().filter_map(|n| tool_lookup.get(n).cloned()).collect()
            }));
            let mut context =
                AgentContext { system_prompt: Some(system_prompt), messages: Vec::new(), tools };
            let llm: Arc<dyn LlmStream> =
                Arc::new(ProviderLlmStream::new(Arc::clone(&self.provider)));
            let cancel = CancellationToken::new();
            let agent_id = next_uuid();
            let agent_label = opts.agent_type.clone().unwrap_or_else(|| "general".into());
            let sink_agent_id = agent_id.clone();
            let sink: EventSink = Arc::new(move |ev: AgentEvent| {
                if let (Some(cb), AgentEvent::ToolExecutionEnd { tool_name, result, .. }) =
                    (&on_progress, &ev)
                {
                    cb(SubAgentProgress {
                        agent_id: sink_agent_id.clone(),
                        agent_type: agent_label.clone(),
                        thought: String::new(),
                        thought_thinking: None,
                        last_tool: Some(tool_name.clone()),
                        last_tool_args: None,
                        last_tool_status: None,
                        last_tool_result: Some(content_text(&result.content)),
                        tool_count: 0,
                        tokens: 0,
                    });
                }
            });
            let output_run = run_agent_loop(
                vec![AgentMessage::user_text(prompt.to_string())],
                &mut context,
                &config,
                &cancel,
                llm,
                sink,
            )
            .await
            .map_err(|e| e.to_string())?;
            // 聚合：最后一条非空 assistant 文本为输出；usage/tool 计数累加。
            let mut output = String::new();
            let mut tool_count = 0u32;
            let mut input_tokens = 0u32;
            let mut output_tokens = 0u32;
            for message in &output_run.messages {
                if let AgentMessage::Assistant(a) = message {
                    let text = assistant_text(&a.content);
                    if !text.is_empty() {
                        output = text;
                    }
                    tool_count += a
                        .content
                        .iter()
                        .filter(|b| matches!(b, ContentBlock::ToolUse { .. }))
                        .count() as u32;
                    input_tokens += a.usage.input_tokens;
                    output_tokens += a.usage.output_tokens;
                }
            }
            let structured =
                if opts.structured_output { extract_structured_output(&output) } else { None };
            Ok(SubAgentResult {
                kind: "ok".into(),
                agent_id: Some(agent_id),
                output,
                structured,
                model: Some(model),
                token_count: input_tokens + output_tokens,
                tool_count,
                input_tokens,
                output_tokens,
                cost_usd: 0.0,
                worktree_path: None,
            })
        })
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// convert_to_llm / helpers
// ══════════════════════════════════════════════════════════════════════════════

/// 基础 `convert_to_llm`：`User`/`Assistant`/`ToolResult` 透传，`Custom` 过滤。
/// ToolResult 的 Image 块压平进 `ToolResultContentBlock.images`（OpenAI 线协议
/// tool 结果无图片位）。与 server `basic_convert_to_llm` 同语义。
fn cli_convert_to_llm() -> ConvertToLlm {
    Arc::new(|messages: &[AgentMessage]| {
        messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::User(u) => {
                    Some(InputMessage { role: Role::User, content: u.content.clone() })
                }
                AgentMessage::Assistant(a) => Some(InputMessage {
                    role: Role::Assistant,
                    content: a
                        .content
                        .iter()
                        .map(|b| match b {
                            ContentBlock::Text { text } => {
                                InputContentBlock::Text { text: text.clone() }
                            }
                            ContentBlock::Thinking { thinking } => {
                                InputContentBlock::Thinking { thinking: thinking.clone() }
                            }
                            ContentBlock::ToolUse { id, name, input } => InputContentBlock::ToolUse {
                                id: id.clone(),
                                name: name.clone(),
                                input: input.clone(),
                            },
                            ContentBlock::Image { image_url } => {
                                InputContentBlock::Image { image_url: image_url.clone() }
                            }
                        })
                        .collect(),
                }),
                AgentMessage::ToolResult(t) => {
                    let mut text = String::new();
                    let mut images = Vec::new();
                    for block in &t.content {
                        match block {
                            ContentBlock::Text { text: piece } => {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(piece);
                            }
                            ContentBlock::Image { image_url } => images.push(image_url.clone()),
                            _ => {}
                        }
                    }
                    Some(InputMessage {
                        role: Role::Tool,
                        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                            tool_use_id: t.tool_call_id.clone(),
                            content: text,
                            images,
                            is_error: t.is_error,
                        })],
                    })
                }
                _ => None,
            })
            .collect()
    })
}

/// 内容块文本拼接（多块 `\n` 连接）。
fn content_text(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// assistant 文本（等价 [`content_text`]，语义命名便于阅读）。
fn assistant_text(content: &[ContentBlock]) -> String {
    content_text(content)
}

// ══════════════════════════════════════════════════════════════════════════════
// Execution & rendering
// ══════════════════════════════════════════════════════════════════════════════

/// 执行一轮并渲染事件流（REPL / REPL 首条 prompt）。
async fn run_turn(
    host: &mut CliHost,
    input: &str,
    session: &SessionStateHandle,
    observer: &Option<Arc<dyn SessionObserver>>,
    session_id: &str,
    turn_counter: &Arc<AtomicU64>,
) {
    // 应用会话级 effort → max_tokens（/effort）。
    {
        let s = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        host.config.max_tokens = match s.effort.as_str() {
            "low" => 1024,
            "high" => 8192,
            _ => 4096,
        };
    }
    // UserPromptSubmit 钩子：blocking 拒绝本轮。
    if let Err(err) = host.hooks.user_prompt_submit(input).await {
        println!("\n[error] user_prompt hook blocked: {err}");
        return;
    }
    let turn = turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
    let sink = render_sink(observer.clone(), session_id.to_string(), turn);
    let prompts = vec![AgentMessage::user_text(input.to_string())];
    let cancel = CancellationToken::new();
    match run_agent_loop(
        prompts,
        &mut host.context,
        &host.config,
        &cancel,
        Arc::clone(&host.llm),
        sink,
    )
    .await
    {
        Ok(out) => append_transcript(&host.transcript, input, &out.messages),
        Err(e) => println!("\n[error] {e}"),
    }
}

/// print 模式：单轮执行 + 输出格式渲染 + 预算跟踪 + JSON Schema 校验。
async fn run_print(host: &mut CliHost, input: &str, format: &str, config: &CliConfig) {
    let sink = render_sink_for_print(format);
    let prompts = vec![AgentMessage::user_text(input.to_string())];
    let cancel = CancellationToken::new();
    let mut total_cost: f64 = 0.0;
    let mut final_text = String::new();

    // 预算跟踪：sink 不可变借用 config，改在事件循环外经 channel 消费？
    // print 模式事件无法在 sink 中断 run——预算超限以「事后告警 + 校验失败」
    // 近似（最小宿主降级实现）。
    let budget_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let budget_sink = {
        let format = format.to_string();
        let json_events = Arc::clone(&budget_events);
        Arc::new(move |ev: AgentEvent| {
            if format != "text" {
                if let Ok(json) = serde_json::to_string(&event_json(&ev)) {
                    json_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(json);
                }
            }
            sink(ev);
        })
    };

    match run_agent_loop(
        prompts,
        &mut host.context,
        &host.config,
        &cancel,
        Arc::clone(&host.llm),
        budget_sink,
    )
    .await
    {
        Ok(out) => {
            for message in &out.messages {
                if let AgentMessage::Assistant(a) = message {
                    final_text = assistant_text(&a.content);
                    total_cost += estimate_cost(&final_text);
                }
            }
            append_transcript(&host.transcript, input, &out.messages);
        }
        Err(e) => eprintln!("\n[error] {e}"),
    }

    if let Some(budget) = config.max_budget_usd {
        if total_cost > budget {
            eprintln!(
                "\n[warn] 估算花费 ${total_cost:.2} 已超过上限 ${budget:.2}（最小宿主不中断 run，仅告警）"
            );
        }
    }

    // --json-schema：对最终输出做 JSON Schema 校验
    if let Some(schema_str) = &config.json_schema {
        match validate_json_schema(&final_text, schema_str) {
            Ok(()) => eprintln!("\n[json-schema] 输出符合 schema"),
            Err(e) => eprintln!("\n[json-schema] 输出不符合 schema: {e}"),
        }
    }

    match format {
        "json" => {
            let events: Vec<Value> = budget_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter_map(|j| serde_json::from_str::<Value>(j).ok())
                .collect();
            let output = json!({ "result": final_text, "events": events });
            println!("{}", serde_json::to_string_pretty(&output).unwrap_or_default());
        }
        "stream-json" => {
            for event in budget_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
                println!("{event}");
            }
        }
        _ => {
            // text — already printed above
        }
    }
}

/// REPL：逐行读取，通过 slash::dispatch 处理斜杠命令，其它文本交给模型。
async fn repl(
    host: &mut CliHost,
    config: &CliConfig,
    session: SessionStateHandle,
    observer: &Option<Arc<dyn SessionObserver>>,
    session_id: &str,
    turn_counter: &Arc<AtomicU64>,
) {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        print!("ava> ");
        std::io::stdout().flush().ok();
        let line = match lines.next() {
            Some(Ok(l)) => l,
            _ => break,
        };
        let trimmed = line.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        if slash::dispatch(
            &trimmed,
            host,
            config,
            Arc::clone(&session),
            observer,
            session_id,
            turn_counter,
        ) {
            continue;
        }
        run_turn(host, &trimmed, &session, observer, session_id, turn_counter).await;
    }
}

/// 交互渲染 sink：文本增量打印 + 工具生命周期行 + skill-learning 观察者分发。
fn render_sink(
    observer: Option<Arc<dyn SessionObserver>>,
    session_id: String,
    turn: u64,
) -> EventSink {
    Arc::new(move |ev: AgentEvent| {
        match &ev {
            AgentEvent::MessageUpdate { delta: StreamDelta::Text { text }, .. } => print!("{text}"),
            AgentEvent::ToolExecutionStart { tool_name, .. } => {
                println!("\n[started] {tool_name}");
            }
            AgentEvent::ToolExecutionEnd { tool_name, is_error, result, .. } => {
                println!("[finished] {tool_name} -> {}", if *is_error { "error" } else { "ok" });
                let _ = result;
            }
            AgentEvent::StepEnd { turn, step, usage } => {
                println!(
                    "\n[step_end] turn={turn} step={step} usage in={} out={}",
                    usage.input_tokens, usage.output_tokens
                );
            }
            _ => {}
        }
        if let Some(obs) = &observer {
            match &ev {
                AgentEvent::MessageEnd { message: AgentMessage::User(u) } => {
                    let text = u
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            InputContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    obs.on_user_message(&session_id, turn, &text);
                }
                AgentEvent::MessageEnd { message: AgentMessage::Assistant(a) } => {
                    obs.on_assistant_message(&session_id, turn, &assistant_text(&a.content));
                }
                AgentEvent::ToolExecutionStart { tool_name, args, .. } => {
                    obs.on_tool_start(&session_id, turn, tool_name, args);
                }
                AgentEvent::ToolExecutionEnd { tool_name, is_error, result, .. } => {
                    obs.on_tool_result(
                        &session_id,
                        turn,
                        tool_name,
                        &content_text(&result.content),
                        if *is_error {
                            ava_harness::tools::ports::ToolOutcomeKind::Failure
                        } else {
                            ava_harness::tools::ports::ToolOutcomeKind::Success
                        },
                    );
                }
                AgentEvent::TurnEnd { .. } => obs.on_turn_end(&session_id, turn),
                _ => {}
            }
        }
    })
}

/// print 模式渲染 sink：text 增量打印，json/stream-json 由外层收集。
fn render_sink_for_print(format: &str) -> EventSink {
    let is_text = format == "text";
    Arc::new(move |ev: AgentEvent| {
        if is_text {
            if let AgentEvent::MessageUpdate { delta: StreamDelta::Text { text }, .. } = &ev {
                print!("{text}");
            }
        }
    })
}

/// 事件摘要 JSON（print json/stream-json 输出）。
fn event_json(ev: &AgentEvent) -> Value {
    match ev {
        AgentEvent::AgentStart => json!({ "type": "agent_start" }),
        AgentEvent::TurnStart { turn } => json!({ "type": "turn_start", "turn": turn }),
        AgentEvent::StepStart { turn, step } => {
            json!({ "type": "step_start", "turn": turn, "step": step })
        }
        AgentEvent::MessageStart { .. } => json!({ "type": "message_start" }),
        AgentEvent::MessageUpdate { delta, .. } => match delta {
            StreamDelta::Text { text } => json!({ "type": "assistant_delta", "text": text }),
            _ => json!({ "type": "message_update" }),
        },
        AgentEvent::ProviderRetrying { attempt, max_retries, delay_ms, reason } => json!({
            "type": "provider_retrying",
            "attempt": attempt,
            "max_retries": max_retries,
            "delay_ms": delay_ms,
            "reason": reason,
        }),
        AgentEvent::MessageEnd { message } => json!({
            "type": "message_end",
            "role": match message {
                AgentMessage::User(_) => "user",
                AgentMessage::Assistant(_) => "assistant",
                AgentMessage::ToolResult(_) => "tool",
                _ => "custom",
            }
        }),
        AgentEvent::ToolExecutionStart { tool_name, args, .. } => {
            json!({ "type": "tool_start", "name": tool_name, "args": args })
        }
        AgentEvent::ToolExecutionUpdate { .. } => json!({ "type": "tool_update" }),
        AgentEvent::ToolExecutionEnd { tool_name, is_error, .. } => {
            json!({ "type": "tool_end", "name": tool_name, "is_error": is_error })
        }
        AgentEvent::StepEnd { turn, step, usage } => json!({
            "type": "step_end",
            "turn": turn,
            "step": step,
            "usage_in": usage.input_tokens,
            "usage_out": usage.output_tokens,
        }),
        AgentEvent::TurnEnd { turn, reason } => {
            json!({ "type": "turn_end", "turn": turn, "reason": reason })
        }
        AgentEvent::AgentEnd { messages, reason } => json!({
            "type": "agent_end",
            "count": messages.len(),
            "reason": reason,
        })
    }
}

/// 估算文本的 token 花费（美元）：约 4 字符/token，$0.015/1K token 输出。
fn estimate_cost(text: &str) -> f64 {
    let tokens = (text.chars().count() as f64 / 4.0).max(1.0);
    tokens / 1000.0 * 0.015
}

/// 对输出文本做 JSON Schema 校验。
///
/// 采用轻量实现：解析 schema 中的 `required` 字段，并校验输出为合法 JSON
/// 且包含这些字段；`type` 约束做基础检查。
fn validate_json_schema(text: &str, schema_str: &str) -> Result<(), String> {
    let schema: Value = serde_json::from_str(schema_str).map_err(|e| format!("非法 schema: {e}"))?;
    let parsed: Value = serde_json::from_str(text).map_err(|e| format!("输出不是合法 JSON: {e}"))?;

    // 检查 type
    if let Some(expected) = schema.get("type").and_then(|v| v.as_str()) {
        let actual = match parsed {
            Value::Object(_) => "object",
            Value::Array(_) => "array",
            Value::String(_) => "string",
            Value::Number(_) => "number",
            Value::Bool(_) => "boolean",
            _ => "null",
        };
        if expected != actual {
            return Err(format!("type 不匹配：期望 {expected}，实际 {actual}"));
        }
    }

    // 检查 required（仅 object）
    if let (Some(required), Some(obj)) = (schema.get("required").and_then(|v| v.as_array()), parsed.as_object()) {
        for field in required {
            let name = field.as_str().ok_or("required 字段非字符串")?;
            if !obj.contains_key(name) {
                return Err(format!("缺少必需字段 `{name}`"));
            }
        }
    }

    Ok(())
}