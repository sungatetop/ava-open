//! `ava-toolkit` — 内置工具实现。
//!
//! 所有工具绑定到一个
//! `Workspace`（路径边界 + 授权根），以原生 [`AgentTool`](ava_harness::tool::AgentTool)
//! 形态供业务层（ava-server）装配消费。
//!
//! 工具分类（risk_level / requires_approval 供权限引擎判定）：
//! - 只读低风险：ReadFile / ListDir / Grep / Glob（可并发）
//! - 写入高风险：WriteFile / EditFile / PowerShell|Bash（需审批、串行）
//! - 交互：RequestDirectory（需审批，授予新根）

mod native;
pub mod a2a;
pub mod agents;
pub mod ansi;
pub mod background;
pub mod background_shell;
/// 全局核心工具名单（单一事实来源在 `ava-tools`，此处原样再导出保持路径稳定）。
pub use ava_harness::tools::core_tools;
pub mod context_status;
pub mod directories;
pub mod exec_policy;
pub mod files;
pub mod interaction;
pub mod jobs;
pub mod new_context;
pub mod pdf;
pub mod plan;
pub mod present;
pub mod pty_interactive;
pub mod registry;
pub mod retention;
pub mod sandbox;
pub mod search;
pub mod search_parser;
pub mod search_tool;
pub mod shell;
pub mod spill;
pub mod spill_policy;
pub mod suggest_tool;
pub mod todo;
pub mod vision;
pub mod view_image;
pub mod web;
pub mod web_search;
pub mod worktree_tools;
pub mod workspace;

pub use a2a::{a2a_tools, A2aSendMessageTool, A2aSquareTools, InstanceRegistry, SquareClient};
pub use agents::{
    agent_tools, agent_tools_with_notify, expert_tools, compile_expert_prompt, DelegateTaskTool,
    ExpertAgentStore, ExpertDef, ExpertInput, ExpertSource, ExpertTools, TaskStatusTool,
    WorkerNotify, WorkerTool,
};
pub use background::{BackgroundManager, SpawnSpec};
pub use background_shell::BackgroundShell;
pub use directories::{DirectoryGrant, RequestDirectory};
pub use exec_policy::{argv_of, default_policy, Decision, ExecPolicy, Rule, RulePattern};
pub use files::{EditFile, ListDir, ReadFile, WriteFile};
pub use interaction::{AskUserQuestion, QuestionAsk, validate_ask_user_question_args};
pub use new_context::{
    validate_new_context_args, NewContext, NEW_CONTEXT_FILES_MAX, NEW_CONTEXT_NOTE_MAX_CHARS,
};
pub use plan::{EnterPlanMode, ProposePlan};
pub use pdf::{pdf_extract_text, pdf_tools, PdfGetInfoTool, PdfReadTool, PdfToMarkdownTool};
pub use present::Present;
pub use registry::Registry;
pub use search::{Glob, Grep};
pub use search_parser::{build_search_url, parse_engine, SearchEngineType, SearchItem, SearchParser};
pub use search_tool::{ExecuteDeferredTool, ToolSearch};
pub use suggest_tool::ToolSuggest;
pub use sandbox::{
    get_platform_sandbox, network_policy_for_mode, network_proxy_config, network_proxy_env,
    is_likely_sandbox_denied, record_sandbox_violation, sandbox_exec_mode, set_exec_mode,
    set_network_proxy, set_platform_sandbox, ExecModeSource, FileSystemSandboxPolicy,
    FileSystemSandboxViolation, FileSystemSandboxViolationReason, NetworkProxyConfig,
    NetworkSandboxPolicy, NetworkSandboxViolation, NoopSandbox, SandboxEscalationDecision,
    SandboxEscalationRequest, SandboxEscalator, SandboxExecRequest, SandboxExecMode,
    SandboxManager, SandboxTransformError, SandboxTransformRequest, SandboxType,
    SandboxViolationBackend, SandboxViolationEvent, SIGSYS_CODE,
};
pub use shell::RunShell;
pub use spill::{
    format_spill_notice, sanitize_segment, SaveTextSpill, SpillLocator, SpillOwner, SpillRef,
    SpillService, SpillSource,
};
pub use spill_policy::{budget_of, retain_with_spill, BoundedText};
pub use todo::{TodoItem, TodoStatus, TodoWrite};
pub use vision::AnalyzeImageTool;
pub use view_image::ViewImageTool;
pub use web::FetchUrlTool;
pub use web_search::{
    BingSearchTool, BraveSearchTool, DuckDuckGoSearchTool, SearXNGSearchTool, TavilySearchTool,
};
pub use worktree_tools::{EnterWorktree, ExitWorktree};
pub use workspace::{Resolved, Workspace};

use std::sync::Arc;

/// 原生四件套（read/bash/edit/write，设计 §5.8）：工厂函数 +
/// `Workspace` 注入，返回 `Arc<dyn AgentTool>`。
///
/// `shell_override` 为 `Some` 时替换默认 `RunShell`（供业务层注入会话感知的
/// shell 包装器）。
pub fn native_core_tools(
    workspace: Arc<Workspace>,
    shell_override: Option<Arc<dyn ava_harness::tool::AgentTool>>,
) -> Vec<Arc<dyn ava_harness::tool::AgentTool>> {
    vec![
        Arc::new(files::ReadFile::new(workspace.clone())),
        Arc::new(files::WriteFile::new(workspace.clone())),
        Arc::new(files::EditFile::new(workspace.clone())),
        shell_override.unwrap_or_else(|| Arc::new(shell::RunShell::new(workspace))),
    ]
}

/// 原生索引工具（ListDir/Grep/Glob，T2 原生化，设计 §5.8）：工厂函数 +
/// `Workspace` 注入；长目录遍历支持取消（取消返回部分结果 + `cancelled` 标记）。
pub fn native_search_tools(
    workspace: Arc<Workspace>,
) -> Vec<Arc<dyn ava_harness::tool::AgentTool>> {
    vec![
        Arc::new(files::ListDir::new(workspace.clone())),
        Arc::new(search::Grep::new(workspace.clone())),
        Arc::new(search::Glob::new(workspace)),
    ]
}

/// 原生待办工具（TodoWrite，T2 原生化）：宿主注入会话级持久化路径（遵循数据
/// 目录约定，如 `<data_dir>/projects/<project-dir>/todos/<sessionId>.json`）。
/// `event_sink`：整表快照事件回调（事件流权威场景，见 [`todo::TodoEventSink`]）。
pub fn native_todo_tool(
    todo_store: std::path::PathBuf,
    event_sink: Option<todo::TodoEventSink>,
) -> Arc<dyn ava_harness::tool::AgentTool> {
    match event_sink {
        Some(sink) => Arc::new(todo::TodoWrite::with_event_sink(todo_store, sink)),
        None => Arc::new(todo::TodoWrite::new(todo_store)),
    }
}

/// 聚合一组内置工具（绑定到工作空间），全部为原生
/// [`AgentTool`](ava_harness::tool::AgentTool) 形态（批次 A 收口）。
///
/// `owner`：本组工具的后台任务归属会话（`BackgroundShell` 与晋升任务按会话
/// 隔离；见 `jobs::JobSpec::owner`）。
///
/// 返回：pdf 三件、BackgroundShell、交互族（AskUserQuestion / RequestDirectory /
/// ProposePlan / EnterPlanMode / NewContext）、GetContextRemaining。`RequestDirectory`
/// 需业务层注入授权回调；交互工具族与 GetContextRemaining 的真实执行由引擎按工具名走
/// 专用分支，这里注册 schema 载体 + 兜底（无回调时返回「不可用」）。
pub fn builtin_tools(
    workspace: Arc<Workspace>,
    owner: jobs::SessionId,
) -> Vec<Arc<dyn ava_harness::tool::AgentTool>> {
    // pdf 工具族（批次 A 原生化）。
    let mut tools: Vec<Arc<dyn ava_harness::tool::AgentTool>> = pdf::pdf_tools();
    // BackgroundShell：按 owner 隔离的后台任务查询/等待/终止。
    tools.push(Arc::new(background_shell::BackgroundShell::new(
        background::BackgroundManager::shared(),
        owner,
    )));
    // 交互工具族（批次 A 原生化）：真实交互由引擎按工具名走专用分支
    // （AskUserQuestion → question_asker、RequestDirectory → directory_requester、
    // ProposePlan → plan_approver、EnterPlanMode → 用户确认 + SessionContext
    // 切模式），这里仅注册 schema 载体 + 兜底（无回调时返回「不可用」）。
    tools.push(Arc::new(AskUserQuestion::new()));
    tools.push(Arc::new(RequestDirectory::new(workspace.clone())));
    // 显式交付（只读宣告，借鉴 dsh tool-present）：成功后由 server sink 广播
    // deliverables_presented 事件，前端轮尾渲染交付卡片。
    tools.push(Arc::new(present::Present::new(workspace)));
    tools.push(Arc::new(ProposePlan::new()));
    tools.push(Arc::new(EnterPlanMode::new()));
    // NewContext（整窗切换，设计 §5.2）：真实执行由 server 交互分支处理
    // （校验 → 登记 pending_handoff → 批后提交边界，run 不终止）。
    tools.push(Arc::new(new_context::NewContext::new()));
    // GetContextRemaining（批次 A 原生化）：真实数据由引擎对 GetContextRemaining
    // 走专用分支（读会话状态计算余量）。
    tools.push(Arc::new(context_status::GetContextRemaining::new()));
    tools
}

/// 由内置工具构建一个可注入引擎的具体注册表。
///
/// 额外注入 `ToolSearch` 与 `ExecuteDeferredTool`（按需工具装配：先检索再执行）。
/// 这两个工具需要引用注册表自身以搜索/执行全部工具，故先构建「不含自身」的基础注册表
/// 供其引用，再合成为最终注册表（避免循环依赖）。
///
/// `extra_tools` 为可选的外部工具列表（如 MCP / 业务工具，原生
/// `Arc<dyn AgentTool>` 形态），合并到返回的注册表中。
/// `todo_store` 语义见 [`native_todo_tool`]；`owner` 语义见 [`builtin_tools`]。
pub fn builtin_registry(
    workspace: Arc<Workspace>,
    owner: jobs::SessionId,
    extra_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
    todo_store: std::path::PathBuf,
) -> Registry {
    // 工具列表只构建一次；元工具（ToolSearch / ExecuteDeferredTool / ToolSuggest）
    // 需要引用「不含自身」的基础注册表，用 Arc 克隆共享快照避免循环依赖。
    let mut all = builtin_tools(workspace.clone(), owner);
    let mut native = native_core_tools(workspace.clone(), None);
    native.extend(native_search_tools(workspace));
    native.push(native_todo_tool(todo_store, None));
    all.extend(native);
    all.extend(extra_tools);
    let base_registry: Arc<dyn ava_harness::tools::ToolRegistry> =
        Arc::new(Registry::new(all.clone()));

    all.push(Arc::new(ToolSearch::new(Arc::clone(&base_registry))));
    all.push(Arc::new(ExecuteDeferredTool::new(Arc::clone(&base_registry))));
    // ToolSuggest：按任务描述建议可用工具（引用同一 base_registry，覆盖全部工具）。
    all.push(Arc::new(ToolSuggest::new(base_registry)));
    Registry::new(all)
}
