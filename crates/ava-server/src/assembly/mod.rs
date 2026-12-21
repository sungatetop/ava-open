//! # ava-server 装配层（assembly）
//!
//! 把 providers/secrets、工具面、system_prompt 装配为 `ava-harness` 的
//! [`AssemblyOutput { llm, config, context }`](AssemblyOutput)，供
//! [`ava_harness::run_agent_loop`] 直接消费（设计：`docs/ava-server/design/ava-m5-assembly-design.md`，
//! 工具注册对齐：`docs/ava-harness/design/ava-harness-tool-registration-alignment.md`）。
//!
//! - **唯一装配路径**：本层直接服务 harness loop；
//! - **显式依赖**：router / mcp / plugins / extra_tools 经
//!   [`AssemblyDeps`] 参数传入，不持有 `SessionService` 引用（避免 Arc 成环，
//!   对齐 runtime.rs 先例）；
//! - `mod.rs` 只做编排不攒逻辑：provider 解析、工具注册、提示词分节分别在
//!   `provider` / `tools` / `prompt` / `registry` 子模块。

mod prompt;
// M9a：provider/tools 对 crate 内开放（subagent::assemble 复用同一装配基建）。
pub(crate) mod interactive;
pub(crate) mod provider;
pub(crate) mod registry;
pub(crate) mod runtime_ports;
pub(crate) mod tool_search;
pub(crate) mod tools;

/// 分节 1 重组合（turn 级 agent_prompt 变更时宿主调用；prompt 子模块私有）。
pub(crate) use prompt::recompose_section1;
pub use provider::ResolvedProvider;
pub use registry::{RegisteredTool, ToolInfo, ToolRegistry, ToolSource};
pub use tool_search::ToolSearchMode;

/// 基础 `convert_to_llm`（S1 公共化）：实现迁至
/// `ava_harness::agent_runtime`，此处原样 re-export 供 crate 内既有调用方
/// （compaction / memory_pipeline / subagent 装配）继续使用。
pub(crate) use ava_harness::agent_runtime::basic_convert_to_llm;

use std::path::PathBuf;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;

use ava_harness::config::LoopConfig;
use ava_harness::context::AgentContext;
use ava_harness::stream::LlmStream;
use ava_harness::tool::AgentTool;
use ava_providers::ReasoningEffort;

use crate::mcp::McpManager;
use crate::providers::router::ProviderRouter;
use crate::subagent::SubagentWiring;

/// 一次 harness run 的装配输入（M5 最小面 + M10c 生产对齐面）。
pub struct AssemblyInput {
    pub workspace_path: PathBuf,
    /// 会话 id：历史水合（M6 读桥）/ todo 落盘 / instructions 等按会话隔离的事实键。
    pub session_id: Option<String>,
    /// 运行时模型覆盖（`provider:model` 或裸名）；`None` 用会话默认模型。
    pub model: Option<String>,
    /// 会话级思考强度覆盖（对话输入区选择）；`None` 用模型 caps 配置。
    pub reasoning_effort: Option<ReasoningEffort>,
    /// agent 绑定提示词（编译自 AgentDef）；置首覆盖 default 分节。
    pub agent_prompt: Option<String>,
    /// 子代理接线（M9b）：编排/专家工具挂载与事件通道；`None` = 不挂。
    pub subagent: Option<SubagentWiring>,
    /// 会话插话/follow-up 队列（M9c → Inbox 端口，D-021）：实现 harness
    /// `Inbox` 挂 `hooks.inbox`（steering = next-step / follow-up = next-turn，
    /// 队列事实源在宿主，内核在确定性边界批量取走）；`None` = 不桥接。
    pub steering: Option<Arc<crate::steering::SteeringQueue>>,
    /// 注册表作用域（M10c）：决定 goal / workflow / 编排运行 / 会话 shell 覆盖
    /// 是否注入（对齐 sessions `RegistryScope`；TeamMember 引擎 M10d 迁移）。
    pub scope: AssemblyScope,
    /// TodoWrite 落盘路径覆盖（M10d-2，智能体团队成员按成员隔离到团队工作
    /// 空间）：`None` 用默认路径（`<data_dir>/projects/<dir>/todos/<sid>.json`）。
    pub todo_store_path: Option<PathBuf>,
    /// TodoWrite 整表快照事件回调（阶段 D 事件化）：`Some` 时工具在文件落盘后
    /// 把整表快照桥接为 transcript `todo_write` notice（事件流权威投影，会话
    /// 重放可完整重建 todo 状态）；`None` = 仅文件持久化（子代理/成员/测试）。
    pub todo_event_sink: Option<ava_toolkit::todo::TodoEventSink>,
    /// turn 级输入来源探针（方案 `goal-dsh-full-alignment-plan.md` §4.4）：
    /// goal 工具的 `requireDirectHuman` 在 `execute` 时读取此共享值做权限判定。
    /// `Some` = 会话 run 句柄持有的探针；`None` = 无人类在场语境（子代理 /
    /// 群聊 / 测试直构）→ 工具侧 fail-closed 按 `NonHuman` 处理。
    pub turn_probe: Option<Arc<AtomicU8>>,
    /// 按名激活选集（G7，对齐 pi `setActiveToolsByName` 的会话态）：`None` =
    /// 全集默认面；`Some` 后跨 run 保持（assemble 每次按此选集 `resolve_active`，
    /// 而非回到全集）。未知名在 resolve_active 忽略。
    pub active_tools: Option<Vec<String>>,
    /// 工具白名单（G6，对齐 pi `_allowedToolNames`）：`None` = 不限；激活
    /// 选集时过滤（未知名忽略）。默认 `None` 行为不变。
    pub allowed_tools: Option<std::collections::HashSet<String>>,
    /// 工具黑名单（G6，对齐 pi `_excludedToolNames`）：激活选集时剔除。
    pub excluded_tools: std::collections::HashSet<String>,
    /// 工具搜索模式（发现式装配）：`Always`（默认）= core/MCP 豁免直出、其余
    /// 经 `ToolSearch` 发现回注；`Off` = 全量直出（等价历史行为，逃生舱）。
    pub tool_search_mode: ToolSearchMode,
    /// 沙箱执行模式动态源（会话审批档位联动 seam）：`Some` 时 shell 工具每次
    /// 执行前解析生效模式（`Full` 档 → 直通），优先于静态沙箱设置；`None` =
    /// 仅用静态设置。
    pub exec_mode_source: Option<Arc<dyn ava_toolkit::ExecModeSource>>,
    /// 沙箱拒绝升级器（宿主审批通道 seam）：`Some` 时 shell 工具在沙箱拒绝后
    /// 请求宿主审批（审批卡下发由升级器负责），allowed-once → 直通重放；
    /// `None` = 维持 fail-closed（拒绝原样回填）。
    pub shell_escalator: Option<Arc<dyn ava_toolkit::SandboxEscalator>>,
}

/// 注册表作用域（M10c；对齐 sessions `RegistryScope` 的 harness 装配等价物）。
///
/// 普通会话（Session）注入 goal / workflow / 编排运行工具与会话感知 shell；
/// 群聊唤起会话（GroupChat）为对等主智能体，排除上述工具（避免无人值守误用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AssemblyScope {
    #[default]
    Session,
    GroupChat,
}

/// 条目上限缺省值（`AVA_MEMORY_INJECTION_MAX_ENTRIES` 可覆盖）。
pub const MEMORY_INJECTION_MAX_ENTRIES: usize = 30;
/// 渲染字节预算缺省值（`AVA_MEMORY_INJECTION_MAX_BYTES` 可覆盖）。
pub const MEMORY_INJECTION_MAX_BYTES: usize = 4096;

/// 记忆索引注入限额（M2）：条目上限 + 渲染后字节预算（超限按行截断，
/// 行序即重要度序——由整合 agent 维护）。
#[derive(Debug, Clone, Copy)]
pub struct MemoryInjectionLimits {
    /// 条目数上限（取 `MEMORY.md` 前 N 条索引行）。
    pub max_entries: usize,
    /// 渲染后字节预算。
    pub max_bytes: usize,
}

impl Default for MemoryInjectionLimits {
    fn default() -> Self {
        Self {
            max_entries: MEMORY_INJECTION_MAX_ENTRIES,
            max_bytes: MEMORY_INJECTION_MAX_BYTES,
        }
    }
}

impl MemoryInjectionLimits {
    /// 环境变量覆盖（沿用 `AVA_MEMORY_CONSOLIDATE_THRESHOLD` 模式：env 优先、
    /// 缺省内置；非法值回退缺省）。
    pub fn from_env() -> Self {
        let parse = |key: &str, default: usize| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(default)
        };
        Self {
            max_entries: parse(
                "AVA_MEMORY_INJECTION_MAX_ENTRIES",
                MEMORY_INJECTION_MAX_ENTRIES,
            ),
            max_bytes: parse("AVA_MEMORY_INJECTION_MAX_BYTES", MEMORY_INJECTION_MAX_BYTES),
        }
    }
}

/// 记忆注入开关（`AVA_MEMORY_INJECTION`，缺省开；`off` / `false` / `0` 关闭）。
pub fn memory_injection_enabled() -> bool {
    match std::env::var("AVA_MEMORY_INJECTION") {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "false" | "0"
        ),
        Err(_) => true,
    }
}

/// 记忆索引注入依赖（M2）：数据根 + 限额。store 由提醒总线装配侧按会话
/// workspace 解析（M-reminder 提交 3，`session_run::reminders::memory_source`）；
/// 本结构保留为 `SessionService` → 总线装配的配置载体。
#[derive(Debug, Clone)]
pub struct MemoryInjection {
    /// 记忆数据根：`MemoryPaths::resolve` 按会话 workspace 哈希解析出
    /// per-workspace store（与提取流水线 / 会话记忆工具同一口径）。
    pub data_dir: PathBuf,
    /// 注入限额。
    pub limits: MemoryInjectionLimits,
}

/// 装配依赖快照（由 `SessionService::assembly_deps` 产出，或测试直接构造）。
pub struct AssemblyDeps {
    pub data_dir: PathBuf,
    /// 本轮运行的分区上下文：spill / todo / secrets 等用户私有根由此派生
    /// （memory 等全局数据仍走 `data_dir`）。
    pub partition: Arc<ava_harness::transcript::UserPartition>,
    pub router: Arc<std::sync::Mutex<ProviderRouter>>,
    /// 会话默认模型（`provider:model`）。
    pub default_model: String,
    pub mcp: Arc<McpManager>,
    pub plugins: Arc<crate::plugins::PluginManager>,
    /// 与工作空间无关的共享工具（browser/memory/skills 等），原生 [`AgentTool`]
    /// 的 Arc 共享形态（快照复用，无深拷贝；Box 存量口径已全部原生化）。
    pub extra_tools: Vec<Arc<dyn AgentTool>>,
    /// 创作（creative）工具管理器（M10c）：按会话 workspace 重建工具，`None` 不注入。
    pub creative: Option<Arc<ava_creative::CreativeManager>>,
    /// 工作流服务（M10c）：WorkflowRun/WorkflowSave 工具注入，`None` 不注册。
    pub workflow: Option<Arc<crate::workflow::WorkflowService>>,
    /// 编排服务（M10c）：OrchestrationRun 工具注入，`None` 不注册。
    pub orchestration: Option<Arc<crate::orchestration::OrchestrationService>>,
    /// ComfyUI 连接服务：comfy 双工具注入，`None` 不注册。
    pub comfy: Option<Arc<crate::comfy_service::ComfyService>>,
    /// TTS 服务：speak 工具注入，`None` 不注册（注册时按 enabled 过滤）。
    pub tts: Option<Arc<crate::tts_service::TtsService>>,
    /// 子代理配额（P1-5）：并发上限与 spawn 深度（`SessionService::assembly_deps`
    /// 按环境变量解析；默认 8/3）。
    pub subagent_limits: crate::subagent::SubAgentLimits,
    /// 后台完成通知投递端口（双通道：空闲唤醒开轮 / busy 步间插话；见
    /// `sessions::background_notify::deliver_completion_notice`）。闭包内部自行
    /// spawn 异步投递；`None` = 未接线（worker 完成通知降级为插话直推）。
    pub completion_delivery: Option<crate::sessions::background_notify::CompletionDelivery>,
}

/// 装配产物：直接喂 `run_agent_loop`。
pub struct AssemblyOutput {
    pub llm: Arc<dyn LlmStream>,
    pub config: LoopConfig,
    pub context: AgentContext,
    /// Provider 解析产物（子代理压缩装配复用：summarizer = provider + bare_model）。
    pub resolved: ResolvedProvider,
    /// 工具元数据侧表（过渡保留，P4 后由 `registry` 取代）：`tool_name →
    /// metadata`（激活工具），审批桥权限评估用。
    pub metadata: std::collections::HashMap<String, ava_harness::tools::ToolMetadata>,
    /// 统一工具注册表（G5，对齐 pi `_toolRegistry`）：全量注册面（未门控），
    /// 供按名激活（P3）/ added_tool_names 解析（P4）消费；Arc 供会话句柄
    /// 持有跨 run 快照（G7 查询面）。
    pub registry: Arc<ToolRegistry>,
    /// 分节 1 锚点（turn 级 agent_prompt 重组合拆分依据）：system_prompt 分节 1
    /// 字节长度（尾部起点 = 锚点 + 2）；宿主按此缓存尾部供 per-step 重组合。
    pub agent_section1_len: usize,
}

impl AssemblyDeps {
    /// 深拷贝快照（`extra_tools` 复用 Arc）：子代理宿主持有一份
    /// 独立依赖（`SubAgentHostImpl::new` 按值收权，主装配继续使用原快照）。
    pub(crate) fn snapshot(&self) -> Self {
        Self {
            data_dir: self.data_dir.clone(),
            partition: Arc::clone(&self.partition),
            router: Arc::clone(&self.router),
            default_model: self.default_model.clone(),
            mcp: Arc::clone(&self.mcp),
            plugins: Arc::clone(&self.plugins),
            extra_tools: self.extra_tools.clone(),
            creative: self.creative.clone(),
            workflow: self.workflow.clone(),
            orchestration: self.orchestration.clone(),
            comfy: self.comfy.clone(),
            tts: self.tts.clone(),
            subagent_limits: self.subagent_limits,
            completion_delivery: self.completion_delivery.clone(),
        }
    }
}

/// 顶层编排：provider 解析 → 工具收集 → 提示词分节 → 组装产物。
pub async fn assemble(deps: &AssemblyDeps, input: AssemblyInput) -> Result<AssemblyOutput, String> {
    // 工作区根归一化（对齐 sessions create 的 canonical_workspace_root 先例）。
    let workspace_path = ava_harness::transcript::canonical_workspace_root(&input.workspace_path);
    let input = AssemblyInput {
        workspace_path,
        ..input
    };

    let partition_key = crate::providers::router::ProviderRouter::partition_key(&deps.partition);
    let resolved =
        provider::resolve(&deps.router, Some(&partition_key), &deps.default_model, input.model.as_deref())?;

    // 子代理接线（M9b）：编排工具（SpawnAgent/Worker/TaskStatus）+ 专家工具族
    // 挂主装配面；宿主与编排工具共享同一注册中心（配额/深度/中止句柄），
    // spawn 树根 = 会话 id（对齐 codex `parent_thread_id`）。
    let orchestration = match &input.subagent {
        Some(wiring) => {
            let agent_registry = Arc::new(ava_harness::agents::AgentRegistry::new().with_limits(
                Some(deps.subagent_limits.max_concurrent),
                Some(deps.subagent_limits.max_spawn_depth),
            ));
            let (host, catalog) = crate::subagent::build_session_host(
                deps,
                &input,
                wiring,
                Arc::clone(&agent_registry),
            );
            let root_agent_id = input
                .session_id
                .as_deref()
                .map(|id| format!("session-{id}"))
                .unwrap_or_else(|| "main".to_string());
            let mut tools = ava_toolkit::agent_tools_with_notify(
                Arc::clone(&host),
                wiring.task_registry.clone(),
                Arc::clone(&agent_registry),
                root_agent_id,
                worker_notify(
                    &input.steering,
                    deps.completion_delivery.as_ref(),
                    input.session_id.as_deref(),
                ),
                Some(catalog),
            );
            if let Some(store) = &wiring.expert_store {
                tools.extend(ava_toolkit::expert_tools(
                    Arc::clone(store),
                    Arc::clone(&host),
                ));
            }
            // 团队协作工具（P2-1）：开关默认关闭；开启时追加 teammate/
            // TeamStatus/SendMessage/Inbox——SubAgentHost 与 AgentRegistry 复用
            // 同一实例（配额统一），MessageBus 按会话新建（消息不跨会话泄漏）。
            if wiring.team_tools_enabled {
                let session_id = input.session_id.as_deref().unwrap_or("main");
                let short = session_id.get(..8).unwrap_or(session_id);
                tools.extend(ava_harness::agents::multi_agent_tools(
                    Arc::clone(&host),
                    agent_registry,
                    Arc::new(ava_harness::agents::MessageBus::new()),
                    format!("team-{short}"),
                    format!("main:{session_id}"),
                ));
            }
            tools
        }
        None => Vec::new(),
    };

    let mut registry = tools::build_registry(
        &tools::ToolDeps {
            default_model: &deps.default_model,
            data_dir: &deps.data_dir,
            partition: deps.partition.as_ref(),
            mcp: &deps.mcp,
            plugins: &deps.plugins,
            extra_tools: &deps.extra_tools,
            creative: &deps.creative,
            workflow: &deps.workflow,
            orchestration: &deps.orchestration,
            comfy: &deps.comfy,
            tts: &deps.tts,
        },
        &input,
        &resolved,
        &orchestration,
    )
    .await;
    // 历史水合（M6 读桥）前移：发现式装配的 hydration 播种依赖完整历史。
    // session_id 有 JSONL 则载入，新会话无文件 → 空历史。
    let messages = match input.session_id.as_deref() {
        Some(id) => crate::bridges::history::load_history(
            deps.partition.as_ref(),
            &input.workspace_path,
            id,
        )?,
        None => Vec::new(),
    };
    // 发现集（单一事实来源）：hydration 播种（历史 added_tool_names 并集，
    // 跨会话恢复稳定）+ 运行期 resolve_added_tools 钩子同步（见下方闭包）。
    let discovered = Arc::new(tool_search::DiscoveredTools::new());
    discovered.insert_all(&tool_search::collect_discovered_from_history(&messages));
    // 激活选集（G6/G7）：显式选集 ∪ 动态源（§5.7 refresh 语义：Mcp/Plugin
    // 新源工具自动激活，重建后消失的动态名自然失效）→ 按名 + 门控过滤
    // （未知名忽略），产出即 `AgentContext.tools`。
    //
    // 工具搜索模式：`Off` 保持现状（显式选集透传，`None` = 全集受门控）；
    // `Always` 展开直出名集（core ∪ MCP/插件 MCP 源豁免 ∪ 显式选集 ∪ 已发现）
    // 并注册 ToolSearch/ExecuteDeferredTool 元工具，其余注册工具进发现语料；
    // `Auto { percent }` 按延迟池 token 估算对上下文窗口阈值判定（超阈同
    // Always，否则全量直出）。
    let explicit = input
        .active_tools
        .as_ref()
        .map(|names| registry.merge_dynamic_selection(names));
    let context_window = ava_harness::compaction::tokens::get_context_window(&resolved.bare_model);
    let (selection, deferred_active) = tool_search::apply_tool_search_mode(
        &mut registry,
        input.tool_search_mode,
        explicit,
        &discovered,
        input.allowed_tools.as_ref(),
        &input.excluded_tools,
        context_window,
    );
    let registry = Arc::new(registry);
    let active = registry.resolve_active(
        selection.as_deref(),
        input.allowed_tools.as_ref(),
        &input.excluded_tools,
    );
    // 下发排序稳定（P1c，设计 §3.1）：Always/Auto 模式 core 前缀 + 其余按名
    // 排序（prompt-cache 稳定；工具分节/元数据随 active 同步）；Off 保持注册
    // 序（与历史行为逐字节等价的回归承诺）。
    let active = match input.tool_search_mode {
        ToolSearchMode::Always | ToolSearchMode::Auto { .. } => {
            tool_search::sort_direct_prefix(active)
        }
        ToolSearchMode::Off => active,
    };
    // 审批侧表 = 门控视图全集（非激活集）：ExecuteDeferredTool 使未激活工具
    // 同轮可达（发现转发），转发调用的审批必须按内层真实等级评估，否则回退
    // 元工具 wrapper 的 high 元数据导致 Auto 档全量弹卡。
    let metadata =
        registry.metadata_for_registry(input.allowed_tools.as_ref(), &input.excluded_tools);
    // 工具 prompt 贡献（G7）：激活工具的 snippet/guidelines 注入工具分节
    // （对齐 pi setActiveToolsByName → _rebuildSystemPrompt 的联动）。
    let tool_prompts: Vec<prompt::ToolPromptInfo> = active
        .iter()
        .map(|tool| prompt::ToolPromptInfo {
            name: tool.definition().name,
            snippet: tool.prompt_snippet(),
            guidelines: tool.prompt_guidelines(),
        })
        .collect();
    let system_prompt = prompt::build_system_prompt(
        &prompt::PromptDeps {
            default_model: &deps.default_model,
            data_dir: &deps.data_dir,
            // 工具发现指引（延迟池实际生效时注入，设计 §3.2）：实际下发 core
            // 名 + 延迟池激活态（Auto 低于阈值/Off 均不注入）。
            tool_discovery: if deferred_active {
                ava_harness::tools::system_prompt::using_tools_section(
                    &active
                        .iter()
                        .map(|t| t.definition().name)
                        .filter(|n| ava_harness::tools::is_core_tool(n))
                        .collect::<Vec<_>>(),
                    true,
                )
            } else {
                None
            },
            // 记忆目录分节：项目级 + 系统级全局库路径（与记忆工具/slot 注入同
            // 口径解析；解析失败整节省略）。
            memory_section: prompt::memory_directory_section(
                deps.partition.as_ref(),
                &input.workspace_path,
            ),
        },
        &input,
        &tool_prompts,
    )
    .map_err(|e| e.to_string())?;
    // 分节 1 锚点（turn 级 agent_prompt 重组合拆分依据）：与 system_prompt
    // 同次装配产出，宿主按锚点缓存尾部。
    let agent_section1_len = system_prompt.agent_section1_len;
    let system_prompt = system_prompt.prompt;

    // LoopConfig：默认 Parallel / max_tool_steps None（M5 无运营兜底诉求），
    // hooks 仅必需的 convert_to_llm（M7 审批、M8 压缩经对应钩子扩展）。
    let mut config = LoopConfig::new(resolved.bare_model.clone(), basic_convert_to_llm());
    // 视觉门控（对齐 dsh）：裸模型无视觉能力时，请求视图含图片块即 fail-loud。
    config.vision = resolved.vision;
    // 思考强度（对齐 dsh 单字段语义）：模型管理配置的默认档位/档位声明 → 循环
    // 覆盖位。off 单档驱动开关（渲染层 effort=Off → thinking disabled /
    // enable_thinking=false），非 Off 档位不写 thinking 字段。
    if let Some(caps) = &resolved.capabilities {
        if let Some(effort) = caps.reasoning_effort {
            config.reasoning_effort = Some(effort);
        }
        // 档位声明透传（渲染层查表取线协议拼写；None = 枚举名透传）。
        if let Some(efforts) = &caps.reasoning_efforts {
            config.reasoning_efforts = Some(efforts.clone());
        }
        // 思考开关线协议形态（per-route，ADR-001）：缺省 None → DeepSeek 形态。
        config.thinking_format = caps.thinking_format;
        // max_tokens（输出预留）接入模型元数据：max_output_tokens 优先，
        // 缺省回退 harness 默认（32768）。旧默认 4096 会被开思考模型的
        // thinking 整段烧光，正文零产出且 Length 静默收场。
        if let Some(output) = caps.context_window_output {
            config.max_tokens = output;
        }
        // 流式 usage 回传开关（per-route 兼容性声明，对齐 dsh
        // streamOptions.includeUsage）：条目缺省 true 保持 usage 末端帧锚点；
        // 不认 stream_options 的网关可在模型管理关闭。
        config.stream_usage = caps.stream_usage;
        // 采样参数（模型管理「高级配置」）：模型级配置必须在对话路径同样生效，
        // 否则用户配的 temperature/top_p/top_k 只在测试请求里起作用。部分模型
        // 对取值有硬约束（Kimi 3.1 要求 temperature=1），漏接线会直接请求失败。
        if let Some(sampling) = &caps.sampling {
            config.temperature = sampling.temperature;
            config.top_p = sampling.top_p;
            config.top_k = sampling.top_k;
        }
    }
    // 会话级思考强度覆盖（对话输入区选择，最高优先）。
    if let Some(effort) = input.reasoning_effort {
        config.reasoning_effort = Some(effort);
    }
    // added_tool_names 宿主解析（§5.4/§9）：按名查注册表（未知名忽略），叠加
    // 本次装配门控；runner 在工具批次落定后去重追加进 context.tools（对齐 pi
    // addedToolNames → 注册表注册语义）。
    config.hooks.resolve_added_tools = Some({
        let registry = Arc::clone(&registry);
        let discovered = Arc::clone(&discovered);
        let allowed = input.allowed_tools.clone();
        let excluded = input.excluded_tools.clone();
        Arc::new(move |names: &[String]| {
            // 发现回注同步：发现集与 context.tools 增量保持同一事实源（RegistryView
            // 的 is_direct / ToolSearch 语料即时反映，重复发现自动收窄为空集）。
            discovered.insert_all(names);
            registry.resolve_active(Some(names), allowed.as_ref(), &excluded)
        })
    });
    // 插话/排队桥接（M9c → Inbox 端口，D-021）：队列实现 harness `Inbox`——
    // steering = next-step（内核每 step 前在取消检查之后 claim 整批）、
    // follow-up = next-turn（turn 边界每轮取一条开新轮，D-019）。队列事实源
    // 在宿主，内核经端口在确定性边界批量取走。
    if let Some(queue) = &input.steering {
        config.hooks.inbox = Some(Arc::clone(queue) as Arc<dyn ava_harness::Inbox>);
    }
    let context = AgentContext {
        system_prompt: Some(system_prompt),
        messages,
        tools: active,
    };
    let llm = provider::llm_stream(&resolved);
    Ok(AssemblyOutput {
        llm,
        config,
        context,
        metadata,
        registry,
        resolved,
        agent_section1_len,
    })
}

/// 后台 worker 完成通知（M9c → 双通道投递）：会话存在 steering 队列时构造转发
/// 闭包——toolkit `WorkerTool` 完成/失败回调转 `<task-notification>`（payload
/// 含 `agent_id` sidechain 反查键）。接线了投递端口（`completion_delivery` +
/// `session_id`）时经统一投递层双通道投递（空闲唤醒 / busy 插话，闭包内自行
/// spawn）；否则降级为插话直推（`SteeringQueue::notify_worker_completion`）。
/// 无队列返回 `None`（通知仅进 TaskRegistry）。
fn worker_notify(
    steering: &Option<Arc<crate::steering::SteeringQueue>>,
    completion_delivery: Option<&crate::sessions::background_notify::CompletionDelivery>,
    session_id: Option<&str>,
) -> Option<ava_toolkit::WorkerNotify> {
    let queue = Arc::clone(steering.as_ref()?);
    let delivery = completion_delivery.cloned();
    let session_id = session_id.map(str::to_string);
    Some(Arc::new(
        move |task_id: &str, agent_id: Option<&str>, status: &str, output: &str| match (
            &delivery,
            &session_id,
        ) {
            (Some(deliver), Some(sid)) => {
                let text = crate::steering::worker_completion_notice_text(
                    task_id, agent_id, status, output,
                );
                deliver(sid.clone(), text);
            }
            _ => queue.notify_worker_completion(task_id, agent_id, status, output),
        },
    ) as ava_toolkit::WorkerNotify)
}

#[cfg(test)]
pub(crate) mod test_support {
    //! 共享测试桩：最小 Provider 实现（供 provider/tools/mod 测试复用）与
    //! 脚本化 LLM 流（供 subagent 宿主测试驱动完整子 run）。

    use ava_providers::error::{ApiError, Result as PResult};
    use ava_providers::provider::{EventStream, ProviderKind};
    use ava_providers::types::{ContentBlock, MessageRequest, MessageResponse, Usage};
    use ava_providers::ModelCapabilities;
    use ava_providers::{Provider, RetryListener};

    /// 最小 Provider 桩：`capabilities` 返回可配置的 vision 标志。
    #[derive(Clone)]
    pub(crate) struct FakeProvider {
        pub(crate) vision: bool,
    }

    #[async_trait::async_trait]
    impl Provider for FakeProvider {
        async fn send_message(
            &self,
            _r: &MessageRequest,
            _on_retry: Option<RetryListener<'_>>,
        ) -> PResult<MessageResponse> {
            Ok(MessageResponse {
                model: "test".into(),
                content: vec![ContentBlock::Text { text: "hi".into() }],
                usage: Usage::default(),
                stop_reason: Some("end_turn".into()),
                request_id: None,
            })
        }

        async fn stream_message(
            &self,
            _r: &MessageRequest,
            _on_retry: Option<RetryListener<'_>>,
        ) -> PResult<EventStream> {
            Err(ApiError::MissingField("no stream".into()))
        }

        fn kind(&self) -> ProviderKind {
            ProviderKind::OpenAiCompatible
        }

        fn capabilities(&self, _model: &str) -> ModelCapabilities {
            ModelCapabilities {
                tools: true,
                vision: self.vision,
                ..ModelCapabilities::default()
            }
        }
    }

    /// 脚本化 LLM 流：每次请求按序返回一段预设条目，并记录请求上下文
    /// （供断言 system_prompt / 工具面 / 模型 / 消息结构）。
    pub(crate) struct ScriptedStream {
        pub(crate) requests: std::sync::Arc<std::sync::Mutex<Vec<ava_harness::LlmRequestContext>>>,
        scripts: Vec<Vec<ava_harness::LlmStreamItem>>,
    }

    impl ScriptedStream {
        pub(crate) fn new(
            requests: std::sync::Arc<std::sync::Mutex<Vec<ava_harness::LlmRequestContext>>>,
            scripts: Vec<Vec<ava_harness::LlmStreamItem>>,
        ) -> Self {
            Self { requests, scripts }
        }
    }

    impl ava_harness::LlmStream for ScriptedStream {
        fn stream(
            &self,
            ctx: &ava_harness::LlmRequestContext,
        ) -> futures_util::future::BoxFuture<'_, ava_harness::LlmEventStream> {
            let mut reqs = self
                .requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let idx = reqs.len();
            reqs.push(ctx.clone());
            drop(reqs);
            let items = self.scripts[idx].clone();
            Box::pin(async move {
                Box::new(futures_util::stream::iter(items)) as ava_harness::LlmEventStream
            })
        }
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
