//! 核心工具中心化名单 — 工具按需加载的**全局**单一事实来源。
//!
//! 核心工具始终直出 schema，
//! 不在名单内的工具默认进入延迟池（经 `ToolSearch` 发现后使用）。
//!
//! **维护约定**：
//! - 全局工具默认延迟化（无需任何声明）；若某工具需要全局直出（高频、核心工作流
//!   依赖），必须把其 `ToolDefinition::name` 加入 [`core_tool_names`]；
//! - **场景工具不进名单**：群聊（GroupToolkit）/ 智能体团队（team_task_* / consensus_*）
//!   等仅在对应场景注册的工具，由装配方经 `ToolRegistry::is_direct` 的场景启用集
//!   （`Registry::with_scenario_tools`）在该注册表实例内直接启用——注册即可见，
//!   非对应场景不可见（场景即名单）。
//!
//! 名单是纯名字列表，不含跨 crate 依赖；`ava-toolkit` 经 `pub use` 原样再导出。

/// 核心工具名名单（全局直出 schema、始终对模型可见）。
///
/// 与历史 `ToolExposure::Direct` 声明等价（P1 行为等价迁移）：
/// - `RunShell` 按平台名为 `PowerShell`（Windows）/ `Bash`（Unix），两者都在名单；
/// - `computer`（小写）为 computer-use 工具的历史名称，保持不变；
/// - 元工具（`ToolSearch` / `ExecuteDeferredTool` / `ToolSuggest`）为工具
///   发现/执行的一等公民，始终直出。
pub fn core_tool_names() -> &'static [&'static str] {
    &[
        // 文件（ava-toolkit files.rs）
        "ReadFile",
        "EditFile",
        "WriteFile",
        "ListDir",
        // 检索（ava-toolkit search.rs）
        "Glob",
        "Grep",
        // shell（ava-toolkit shell.rs，按平台名二选一注册）
        "PowerShell",
        "Bash",
        // 任务与交互（ava-toolkit todo.rs / interaction.rs）
        "TodoWrite",
        "AskUserQuestion",
        // 计划（ava-toolkit plan.rs）
        "EnterPlanMode",
        "ProposePlan",
        // 上下文感知（ava-toolkit context_status.rs / new_context.rs）
        "GetContextRemaining",
        "NewContext",
        // PDF（ava-toolkit pdf.rs）
        "PdfGetInfo",
        "PdfRead",
        "PdfToMarkdown",
        // 交付展示（ava-toolkit lib.rs；主会话/群聊/团队共用，Present 成功即宣告交付）
        "Present",
        // 网络抓取与搜索（ava-toolkit web.rs / web_search.rs）
        "WebFetch",
        "BingSearch",
        "BraveSearch",
        "DuckDuckGoSearch",
        "SearxngSearch",
        "TavilySearch",
        // 视觉（ava-toolkit vision.rs / view_image.rs，按模型能力门控注册）
        "AnalyzeImage",
        "ViewImage",
        // 元工具（ava-toolkit search_tool.rs / suggest_tool.rs）
        "ToolSearch",
        "ExecuteDeferredTool",
        "ToolSuggest",
        // 广场专家（ava-toolkit agents/expert.rs；CreateExpertAgent 默认延迟）
        "ListExpertAgents",
        "SearchExpertAgents",
        "DelegateToExpert",
        // 子代理派发（ava-toolkit agents/delegate_task_tool.rs）
        "SpawnAgent",
        // 技能（ava-harness skills/tool.rs，经 skill_tools 注入；DiscoverSkills 走场景启用集）
        "Skill",
        // computer-use（ava-computer）
        "ComputerUse",
        "computer",
        // 语义化桌面操作（ava-computer，Windows 注册；macOS Phase 2 接入，其余
        // 平台 ui_tools 返回空列表，名单多出的名字无副作用）
        "ListApps",
        "UiSnapshot",
        "UiAction",
        // 服务端搜索（ava-server web_search_tool.rs）
        "WebSearch",
        // 浏览器控制（ava-server browser_control_tools.rs；其余 BrowserControl* 默认延迟）
        "BrowserControlStatus",
        "BrowserControlNavigate",
        "BrowserControlExec",
        "BrowserControlTabsList",
        "BrowserControlScreenshot",
    ]
}

/// 是否为全局核心工具（直出 schema）。
pub fn is_core_tool(name: &str) -> bool {
    core_tool_names().contains(&name)
}

#[cfg(test)]
#[path = "core_tools_tests.rs"]
mod tests;
