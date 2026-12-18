//! 工具面注册：各源收集后统一写入 [`ToolRegistry`]（设计
//! `docs/ava-harness/design/ava-harness-tool-registration-alignment.md` §5.5）。
//!
//! 注册顺序 builtin → extra → production → orchestration → mcp/plugin
//! （动态源覆盖同名 builtin，对齐 pi 多源合并、同名后写覆盖语义）。注册面
//! 清单（批次 → `ToolSource`）：
//!
//! | 批次 | 工具 | 来源 |
//! | --- | --- | --- |
//! | M5 | 内置工具（原生四件套含 shell 覆盖，owner 绑定会话）+ 视觉门控 AnalyzeImage/ViewImage | Builtin |
//! | M5 | `extra_tools` 共享工具（含调用方折叠的会话级 `additional_tools`） | Extra |
//! | M10c | creative 创作工具（原生，按会话 workspace 重建） | Production |
//! | M10c | goal 感知工具 GetGoal/UpdateGoal（原生，仅 Session 作用域） | Production |
//! | M10c | workflow 工具 WorkflowRun/WorkflowSave（原生，仅 Session 作用域） | Production |
//! | M10c | 编排运行工具 OrchestrationRun（原生，仅 Session 作用域） | Production |
//! | M10c | FetchUrlTool（正文直返 + extract 显式提取，原生；主装配 + 子代理面共用） | Production |
//! | M10c | API 搜索工具族（密钥/可达性门控，原生；主装配 + 子代理面共用） | Production |
//! | M5 | 编排/专家工具（subagent 接线；仅主装配） | Orchestration |
//! | M5 | MCP | Mcp |
//! | M5 | 插件 MCP | Plugin |
//!
//! 不含（有意分叉，M10 设计 §2）：`ToolSearch` 延迟发现（harness 面全量直出，
//! 无核心/延迟池划分）；computer_use 仅子代理面（由 catalog 按 `subagent_type`
//! 分派）；场景名单标记随 ToolSearch 一并豁免。
//!
//! 原生四件套（ReadFile/WriteFile/EditFile/PowerShell|Bash）为 `Arc<dyn
//! AgentTool>` 直接注册（T1 原生化，取消/进度/diff 能力原生可用）；MCP/插件
//! MCP 工具同为原生 `Arc<dyn AgentTool>`（T5 原生化，取消原生可用）；goal/
//! workflow/编排运行三族同为原生（T4a 原生化）；creative 同为原生（T4b 原生化）；
//! FetchUrl、API 搜索工具族与视觉门控 AnalyzeImage/ViewImage 同为原生（批次 A
//! 原生化）；批次 A 收口后 builtin 面全部原生，`register_all`（Box 适配）退役。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ava_harness::tool::AgentTool;

use super::provider::ResolvedProvider;
use super::registry::{ToolRegistry, ToolSource};
use super::{AssemblyInput, AssemblyScope};

/// 工具面收集依赖（由 [`super::assemble`] 从 `AssemblyDeps` 借用构造）。
pub struct ToolDeps<'a> {
    /// 会话默认模型（`provider:model`；视觉工具携带完整模型名）。
    pub default_model: &'a str,
    /// 会话数据根（memory 等全局数据解析）。
    pub data_dir: &'a Path,
    /// 本轮运行的分区上下文（spill / todo / 搜索密钥等用户私有路径由此派生）。
    pub partition: &'a ava_harness::transcript::UserPartition,
    pub mcp: &'a crate::mcp::McpManager,
    pub plugins: &'a crate::plugins::PluginManager,
    /// 与工作空间无关的共享工具（browser/memory/skills 等）+ 会话级附加工具
    /// （群聊/团队工具由调用方折叠进同一列表），Arc 共享（G8 形态）。
    pub extra_tools: &'a [Arc<dyn AgentTool>],
    /// 创作工具管理器（`None` 不注入）。
    pub creative: &'a Option<Arc<ava_creative::CreativeManager>>,
    /// 工作流服务（`None` 不注册）。
    pub workflow: &'a Option<Arc<crate::workflow::WorkflowService>>,
    /// 编排服务（`None` 不注册）。
    pub orchestration: &'a Option<Arc<crate::orchestration::OrchestrationService>>,
    /// ComfyUI 连接服务（`None` 不注册；注册时按 enabled + 启用清单过滤）。
    pub comfy: &'a Option<Arc<crate::comfy_service::ComfyService>>,
    /// TTS 服务（`None` 不注册；注册时按 enabled 过滤）。
    pub tts: &'a Option<Arc<crate::tts_service::TtsService>>,
}

/// 主装配注册表：基础面（内置 + 共享 + 视觉门控）+ production + orchestration
/// + MCP/plugin，按序注册（同名后写覆盖）。
///
/// `orchestration`（M9b）：已构造好的编排/专家工具（SpawnAgent/Worker/TaskStatus
/// 与专家族，原生形态），子装配路径传空切片。
pub async fn build_registry(
    deps: &ToolDeps<'_>,
    input: &AssemblyInput,
    resolved: &ResolvedProvider,
    orchestration: &[Arc<dyn AgentTool>],
) -> ToolRegistry {
    let mut registry = ToolRegistry::default();

    // 后台任务归属由 jobs 所有权内建（`JobSpec::owner`，阶段 B）：会话装配把
    // RunShell 的 owner 绑定为当前会话，与 BackgroundShell 同源；无会话上下文
    // 的装配保持默认 owner。
    let shell_override = session_shell_override(deps, input);
    let builtin = collect_builtin_tools(deps, input, resolved, shell_override).await;
    for tool in builtin {
        registry.register(tool, ToolSource::Builtin);
    }
    // extra（共享工具已是 AgentTool 形态）：直接注册，metadata 随工具自带。
    for tool in deps.extra_tools {
        registry.register(Arc::clone(tool), ToolSource::Extra);
    }
    // 生产面（creative/goal/workflow/编排运行/FetchUrl/搜索族）：已全量原生，
    // 直接注册。
    let production = collect_production_tools(deps, input, resolved).await;
    for tool in production {
        registry.register(tool, ToolSource::Production);
    }
    for tool in orchestration {
        registry.register(Arc::clone(tool), ToolSource::Orchestration);
    }

    // MCP：会话构建时动态装配，配置变更下次 assemble 即生效；连接经
    // `MCPManager::ensure_conn` 缓存复用（插件 MCP 分源注册）。MCP 工具为
    // 原生 `Arc<dyn AgentTool>`（T5 原生化），直接注册。
    let servers = deps.mcp.load_enabled_servers();
    if !servers.is_empty() {
        let provider = ava_harness::mcp::MCPToolProvider::new(deps.mcp.conns(), servers);
        for tool in provider.build().await {
            registry.register(tool, ToolSource::Mcp);
        }
    }
    let plugin_servers = deps.plugins.enabled_plugin_mcp_servers();
    if !plugin_servers.is_empty() {
        let provider = ava_harness::mcp::MCPToolProvider::new(deps.mcp.conns(), plugin_servers);
        for tool in provider.build().await {
            registry.register(tool, ToolSource::Plugin);
        }
    }
    registry
}

/// 子代理注册表：基础面（内置 + 共享 + 视觉门控）+ Web 抓取/搜索族 + comfy 双
/// 工具（P3a 放行，与主装配同条件注册），**排除 MCP / 其余生产面（goal/
/// workflow/creative/编排运行）/ 编排**——会话级连接不进子上下文，编排/专家
/// 工具不在基础面内，结构上防递归越权。Web 抓取/搜索族为只读调研面，与
/// `read_only_tools()` 白名单对齐（explore/plan 收录，general-purpose/worker
/// 全量放行）；catalog 白/黑名单门控由调用方（`subagent::assemble`）把
/// `AgentDef.allows` 翻译为 [`ToolRegistry::resolve_active`] 的 allowed 集合
/// 生效（与主装配同一条激活路径）。
pub async fn build_subagent_registry(
    deps: &ToolDeps<'_>,
    input: &AssemblyInput,
    resolved: &ResolvedProvider,
) -> ToolRegistry {
    let mut registry = ToolRegistry::default();
    // 子代理 shell 与主装配同源（owner = sidechain agent_id + spill 根注入）：
    // 子代理大输出同样有界化且可恢复；sidechain spill 目录由启动 GC 兜底
    // （sessions::spill_gc——sidechain transcript 级联整目录删，id 不可枚举）。
    let shell_override = session_shell_override(deps, input);
    let builtin = collect_builtin_tools(deps, input, resolved, shell_override).await;
    for tool in builtin {
        registry.register(tool, ToolSource::Builtin);
    }
    // extra：Arc 共享直接注册（与主装配同一批次的 Extra 源）。
    for tool in deps.extra_tools {
        registry.register(Arc::clone(tool), ToolSource::Extra);
    }
    // Web 抓取/搜索族（web 调研面）：与主装配同条件注册（WebFetch spill
    // owner = sidechain id）；是否对某子智能体激活由白名单门控收口。
    for tool in collect_web_tools(deps, input, resolved).await {
        registry.register(tool, ToolSource::Production);
    }
    // comfy 双工具（P3a 放行，设计 §6.3）：与主装配同一注册条件（enabled +
    // 启用清单非空），metadata 保持 low 免审批；前置校验在工具内自带。
    for tool in collect_comfy_tools(deps, resolved.vision) {
        registry.register(tool, ToolSource::Production);
    }
    // speak 工具（TTS，设计 §3.3）：与主装配同一注册条件（enabled），metadata
    // low 免审批；前置校验在工具内自带。
    for tool in collect_tts_tools(deps) {
        registry.register(tool, ToolSource::Production);
    }
    registry
}

/// 会话 shell 覆盖（主装配与子代理注册表同源）：owner 绑定会话 + spill 根
/// 注入（数据目录约定 `<data_dir>/spill/<sessionId>/`，对齐 jobs 目录先例）。
/// 超限完整输出落盘供模型重读；主会话删除连带清理，sidechain 目录由启动 GC
/// 兜底（`sessions::spill_gc`）。无会话上下文返回 `None`（默认 `RunShell`，
/// 纯有界化）。
///
/// 沙箱执行模式动态源（会话审批档位联动）一并注入：`Full` 档「完全放行」
/// 必须贯穿到执行层（直通），否则审批不弹窗但命令仍被沙箱拦截。
fn session_shell_override(
    deps: &ToolDeps<'_>,
    input: &AssemblyInput,
) -> Option<Arc<dyn AgentTool>> {
    input.session_id.as_deref().map(|sid| {
        let ws = Arc::new(ava_toolkit::Workspace::new(&input.workspace_path));
        let shell = ava_toolkit::RunShell::new(ws)
            .with_owner(ava_toolkit::jobs::SessionId::new(sid))
            .with_spill(Arc::new(ava_toolkit::SpillService::new(
                deps.partition.spill(),
            )));
        let shell = match &input.exec_mode_source {
            Some(source) => shell.with_exec_mode_source(Arc::clone(source)),
            None => shell,
        };
        let shell = match &input.shell_escalator {
            Some(escalator) => shell.with_escalator(Arc::clone(escalator)),
            None => shell,
        };
        Arc::new(shell) as Arc<dyn AgentTool>
    })
}

/// 内置工具面（批次 A 收口后全量原生）：原生四件套（含 shell 覆盖）+ builtin
/// 存量族 + 视觉门控；主装配与子装配共享同一收集，`shell_override` 两处均传
/// （子代理与主装配同源，见 [`session_shell_override`]）。
async fn collect_builtin_tools(
    deps: &ToolDeps<'_>,
    input: &AssemblyInput,
    resolved: &ResolvedProvider,
    shell_override: Option<Arc<dyn AgentTool>>,
) -> Vec<Arc<dyn AgentTool>> {
    let ws = Arc::new(ava_toolkit::Workspace::new(&input.workspace_path));
    // 原生面（T1 四件套 + T2 索引/待办）：取消/进度/diff 能力原生可用。
    let todo_path = input.todo_store_path.clone().unwrap_or_else(|| {
        todo_store_path(
            deps.partition,
            &input.workspace_path,
            input.session_id.as_deref(),
        )
    });
    let mut native = ava_toolkit::native_core_tools(Arc::clone(&ws), shell_override);
    native.extend(ava_toolkit::native_search_tools(Arc::clone(&ws)));
    native.push(ava_toolkit::native_todo_tool(
        todo_path,
        input.todo_event_sink.clone(),
    ));
    // builtin 存量族（pdf/后台 shell/交互/上下文余量，批次 A 收口后原生）。
    // owner：后台任务归属会话（RunShell 晋升与 BackgroundShell 查询同源）。
    let owner = ava_toolkit::jobs::SessionId::new(input.session_id.as_deref().unwrap_or("default"));
    native.extend(ava_toolkit::builtin_tools(Arc::clone(&ws), owner));

    // 交互族按作用域门控：群聊/团队成员是**无人值守**的对等智能体，没有用户可
    // 应答——AskUserQuestion / RequestDirectory / ProposePlan / EnterPlanMode /
    // NewContext 的请求事件在团队调度器侧被直接丢弃（见 agent_team::scheduler），
    // 注册它们只会让模型空转甚至卡住。Present / GetContextRemaining / TodoWrite
    // 与交互无关，保留。
    if input.scope != AssemblyScope::Session {
        const UNATTENDED_UNSUPPORTED: [&str; 5] = [
            "AskUserQuestion",
            "RequestDirectory",
            "ProposePlan",
            "EnterPlanMode",
            "NewContext",
        ];
        native.retain(|tool| {
            let name = tool.definition().name;
            !UNATTENDED_UNSUPPORTED.contains(&name.as_str())
        });
    }

    // 视觉门控：仅当当前模型具备视觉能力时注册（批次 A 原生化，直接进原生面）。
    if resolved.vision {
        let full_model = input
            .model
            .clone()
            .unwrap_or_else(|| deps.default_model.to_string());
        native.push(Arc::new(ava_toolkit::AnalyzeImageTool::new(
            Arc::clone(&resolved.provider),
            full_model,
        )));
        native.push(Arc::new(ava_toolkit::ViewImageTool::new()));
    }
    native
}

/// ComfyUI 双工具收集（设计 §6.3）：`enabled` 且启用清单非空才注册，主面与
/// 子代理面共用同一条件。图片块回传按视觉能力门控（设计 §8 P2，对齐
/// ViewImageTool）。
fn collect_comfy_tools(deps: &ToolDeps<'_>, vision: bool) -> Vec<Arc<dyn AgentTool>> {
    let Some(service) = deps.comfy.as_ref() else {
        return Vec::new();
    };
    if !service.enabled() || service.enabled_names().is_empty() {
        return Vec::new();
    }
    crate::comfy_tools::comfy_tools(service, vision)
}

/// TTS speak 工具收集（设计 §3.3）：分区内 `enabled` 才注册，主面与子代理面共用
/// 同一条件；工具产物落当前会话分区。
fn collect_tts_tools(deps: &ToolDeps<'_>) -> Vec<Arc<dyn AgentTool>> {
    let Some(service) = deps.tts.as_ref() else {
        return Vec::new();
    };
    if !service.enabled_in(deps.partition) {
        return Vec::new();
    }
    crate::tts_tools::speak_tools(service, deps.partition.clone())
}

/// M10c 生产对齐面（主装配独有，子代理不含）：creative → goal → workflow →
/// 编排运行 → Web 抓取/搜索族（与子代理面共用，见 [`collect_web_tools`]），
/// 全量原生 `Arc<dyn AgentTool>`（批次 A 后无存量 Box 工具）。顺序无语义，
/// 仅为可读性。
async fn collect_production_tools(
    deps: &ToolDeps<'_>,
    input: &AssemblyInput,
    resolved: &ResolvedProvider,
) -> Vec<Arc<dyn AgentTool>> {
    let ws_path = input.workspace_path.clone();
    let mut native: Vec<Arc<dyn AgentTool>> = Vec::new();

    // creative 创作工具（原生，T4b）：按会话 workspace 重建，生成结果落
    // `<workspace>/assets/generated`。
    if let Some(cm) = deps.creative {
        let ct = crate::creative_tools::CreativeTools::new(Arc::clone(cm));
        native.extend(ct.tools_for_workspace(ws_path.clone()));
    }

    // ComfyUI 双工具（设计 §6.3）：`enabled` 且启用清单非空才注册；P3a 起
    // 子代理面同样放行（`build_subagent_registry` 复用同一收集）。
    native.extend(collect_comfy_tools(deps, resolved.vision));

    // TTS speak 工具（设计 §3.3）：`enabled` 才注册；子代理面同样放行
    //（`build_subagent_registry` 复用同一收集）。
    native.extend(collect_tts_tools(deps));

    // goal 感知工具：**仅普通会话注入**——群聊为对等主智能体，不启用 goal
    // 模式（避免无人值守死循环）。
    if input.scope == AssemblyScope::Session {
        let goal_store = ava_harness::transcript::goal::GoalStore::new_in(
            deps.partition,
            &input.workspace_path,
            input.session_id.as_deref(),
        );
        // turn 级输入来源探针：单次 run 内由 `SessionRunHandle` 持有并随 turn /
        // steering 插话刷新；缺省（子代理 / 测试直构）fail-closed 为 NonHuman，
        // 使 create / edit / pause / resume 在无人类在场时不可用（方案 §4.4）。
        let turn_probe = input.turn_probe.clone().unwrap_or_else(|| {
            Arc::new(std::sync::atomic::AtomicU8::new(
                crate::session_run::TurnSource::NonHuman as u8,
            ))
        });
        native.push(Arc::new(crate::goal_tool::GetGoalTool::new(
            goal_store.clone(),
        )));
        native.push(Arc::new(crate::goal_tool::CreateGoalTool::new(
            goal_store.clone(),
            Arc::clone(&turn_probe),
        )));
        native.push(Arc::new(crate::goal_tool::UpdateGoalTool::new(
            goal_store,
            turn_probe,
        )));

        // workflow 工具：「创建 → 执行」闭环；服务未装配（测试环境）则不注册。
        if let Some(service) = deps.workflow {
            native.push(Arc::new(crate::workflow::WorkflowRunTool::new(
                ws_path.clone(),
                Arc::clone(service),
            )));
            native.push(Arc::new(crate::workflow::WorkflowSaveTool::new(
                ws_path.clone(),
            )));
        }

        // 编排运行工具：发现/运行已发布编排。
        if let Some(service) = deps.orchestration {
            native.push(Arc::new(crate::orchestration::OrchestrationRunTool::new(
                ws_path.clone(),
                Arc::clone(service),
            )));
        }
    }

    // WebFetch + API 搜索族：与子代理注册表共用同一收集。
    native.extend(collect_web_tools(deps, input, resolved).await);
    native
}

/// Web 抓取/搜索工具族（主装配与子代理注册表共用）：FetchUrlTool（正文直返 +
/// extract 显式提取，原生）+ API 搜索族（密钥/可达性门控）。结果规范化边界同
/// RunShell：会话装配注入 spill（超限完整正文落盘供模型重读），无会话上下文
/// 保持纯有界化。
async fn collect_web_tools(
    deps: &ToolDeps<'_>,
    input: &AssemblyInput,
    resolved: &ResolvedProvider,
) -> Vec<Arc<dyn AgentTool>> {
    let mut native: Vec<Arc<dyn AgentTool>> = Vec::new();

    // WebFetch：抓取 URL 转可读文本，默认正文直返；LLM 提取仅 extract=true
    // 显式启用（原生，批次 A）。
    let mut webfetch = ava_toolkit::FetchUrlTool::new().with_llm(
        Arc::clone(&resolved.provider),
        deps.default_model.to_string(),
    );
    if let Some(sid) = input.session_id.as_deref() {
        webfetch = webfetch
            .with_owner(ava_toolkit::jobs::SessionId::new(sid))
            .with_spill(Arc::new(ava_toolkit::SpillService::new(
                deps.partition.spill(),
            )));
    }
    native.push(Arc::new(webfetch));

    native.extend(collect_search_tools(deps).await);
    native
}

/// API 型搜索工具族（原生，批次 A）：密钥从当前分区 secrets.json 读取
/// （key=`search:{engine}`），可经环境变量兜底；未配置密钥/实例地址不注册；
/// DuckDuckGo 免密钥，以可达性探测作门控（进程级缓存 10 分钟）。
async fn collect_search_tools(deps: &ToolDeps<'_>) -> Vec<Arc<dyn AgentTool>> {
    let secret_store = crate::secrets::SecretStore::new(deps.data_dir).ok();
    let mut tools: Vec<Arc<dyn AgentTool>> = Vec::new();
    let search_key = |engine: &str, env: &[&str]| {
        secret_store
            .as_ref()
            .and_then(|s| s.get_in(deps.partition, &format!("search:{engine}")))
            .or_else(|| std::env::var(env.first().unwrap_or(&"")).ok())
    };
    if search_key("bing", &["BING_SEARCH_API_KEY"]).is_some() {
        tools.push(Arc::new(ava_toolkit::BingSearchTool::new(search_key(
            "bing",
            &["BING_SEARCH_API_KEY"],
        ))));
    }
    if search_key("brave", &["BRAVE_SEARCH_API_KEY"]).is_some() {
        tools.push(Arc::new(ava_toolkit::BraveSearchTool::new(search_key(
            "brave",
            &["BRAVE_SEARCH_API_KEY"],
        ))));
    }
    if search_key("tavily", &["TAVILY_API_KEY"]).is_some() {
        tools.push(Arc::new(ava_toolkit::TavilySearchTool::new(search_key(
            "tavily",
            &["TAVILY_API_KEY"],
        ))));
    }
    if search_key("searxng_instance", &["SEARXNG_INSTANCE"]).is_some() {
        tools.push(Arc::new(ava_toolkit::SearXNGSearchTool::new(search_key(
            "searxng_instance",
            &["SEARXNG_INSTANCE"],
        ))));
    }
    if ava_toolkit::DuckDuckGoSearchTool::probe_reachable().await {
        tools.push(Arc::new(ava_toolkit::DuckDuckGoSearchTool::new()));
    } else {
        tracing::info!("DuckDuckGoSearch: 端点探测不可达，跳过注册");
    }
    tools
}

/// todo 落盘路径：`<分区根>/projects/<project-dir>/todos/<sessionId>.json`，
/// 无会话 id 退化 `main.json`（对齐 `projects/<project-dir>` 目录约定）。
pub(crate) fn todo_store_path(
    partition: &ava_harness::transcript::UserPartition,
    workspace_path: &Path,
    session_id: Option<&str>,
) -> PathBuf {
    // 分区上下文显式传入（登录落 users/<uid>/projects，匿名回退公共根）。
    partition
        .root()
        .join("projects")
        .join(ava_harness::transcript::project_dir_for(workspace_path))
        .join("todos")
        .join(format!("{}.json", session_id.unwrap_or("main")))
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
