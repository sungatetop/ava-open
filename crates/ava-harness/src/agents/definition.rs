//! 智能体定义 — 数据驱动描述一个 Agent。
//!
//! 一个智能体 = 系统提示词 + 工具集 + 模型 + 权限模式 + 运行选项。来源可内置 / 用户 / 项目，
//! 优先级：内置 < 用户 < 项目（后者覆盖前者）。
//!
//! 用户/项目可通过 `.ava/agents/*.md`（frontmatter + body）自定义智能体：
//! frontmatter 提供 `name`/`description`/`tools`/`model`
//! 等元信息，body 作为系统提示词。

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 智能体来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    #[default]
    BuiltIn,
    User,
    Project,
}

/// 智能体定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDefinition {
    /// 智能体类型标识（如 "general-purpose" / "explore" / "plan" / "code-review"）。
    pub agent_type: String,
    /// 何时使用 —— 供主智能体决策派发哪个子智能体。
    pub when_to_use: String,
    /// 系统提示词。
    pub system_prompt: String,
    /// 允许的工具（None = 继承默认；"*" = 全部）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// 禁止的工具。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disallowed_tools: Option<Vec<String>>,
    /// 覆盖模型（None = 继承父级）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 权限模式覆盖。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// 最大轮数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// 是否默认后台运行。
    #[serde(default)]
    pub background: bool,
    /// 隔离模式（none / worktree）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    /// 定义级 resume 默认（如 computer-use 专家声明恒复用 sidechain 历史）；
    /// `None` = 不复用。委派方 `opts.resume_history` 可再叠加开启。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_history: Option<bool>,
    /// 来源。
    #[serde(default)]
    pub source: AgentSource,
    /// UI 颜色。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// frontmatter `hooks:` 块声明的生命周期钩子（运行时作用域由引擎装配，
    /// 见 project_rules / 会话装配点）。
    #[serde(default, skip_serializing_if = "crate::hooks::HooksConfig::is_empty")]
    pub hooks: crate::hooks::HooksConfig,
}

impl AgentDefinition {
    /// 便捷构造一个最小定义（默认来源 built-in）。
    pub fn new(agent_type: impl Into<String>, when_to_use: impl Into<String>, system_prompt: impl Into<String>) -> Self {
        Self {
            agent_type: agent_type.into(),
            when_to_use: when_to_use.into(),
            system_prompt: system_prompt.into(),
            tools: None,
            disallowed_tools: None,
            model: None,
            permission_mode: None,
            max_turns: None,
            background: false,
            isolation: None,
            resume_history: None,
            source: AgentSource::BuiltIn,
            color: None,
            hooks: crate::hooks::HooksConfig::default(),
        }
    }

    /// 是否允许某工具。
    pub fn allows(&self, tool_name: &str) -> bool {
        if let Some(disallowed) = &self.disallowed_tools {
            if disallowed.contains(&tool_name.to_string()) {
                return false;
            }
        }
        match &self.tools {
            None => true,
            Some(tools) => tools.iter().any(|t| t == "*" || t == tool_name),
        }
    }
}

/// 智能体注册表入口 —— 聚合内置 + 用户 + 项目定义，按 agent_type 覆盖。
#[derive(Debug, Clone, Default)]
pub struct AgentCatalog {
    defs: Vec<AgentDefinition>,
}

impl AgentCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个定义（后注册者覆盖同 agent_type 的旧定义）。
    pub fn register(&mut self, def: AgentDefinition) {
        self.defs.retain(|d| d.agent_type != def.agent_type);
        self.defs.push(def);
    }

    /// 批量注册。
    pub fn register_all(&mut self, defs: Vec<AgentDefinition>) {
        for d in defs {
            self.register(d);
        }
    }

    /// 按类型查找。
    pub fn get(&self, agent_type: &str) -> Option<&AgentDefinition> {
        self.defs.iter().find(|d| d.agent_type == agent_type)
    }

    /// 列出全部定义。
    pub fn list(&self) -> Vec<&AgentDefinition> {
        self.defs.iter().collect()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

/// 内置智能体集合（`general-purpose` / `explore` / `plan` / `worker`）。
///
/// 工具集约定：
/// - `general-purpose` / `worker`：**全量**工具（可写文件、可跑命令），
///   用于多步实现类任务与后台 worker / 团队队友（leader 委派）。
/// - `explore` / `plan`：**只读**白名单（文件读取/搜索/目录浏览），
///   禁止写入/shell，避免只读子 Agent 越权修改工作区。
pub fn builtin_agents() -> Vec<AgentDefinition> {
    vec![
        AgentDefinition::new(
            "general-purpose",
            "General-purpose agent for researching complex questions, searching for code, and executing multi-step tasks.",
            "You are an agent for Ava. Given the user's message, you should use the tools available \
             to complete the task. Complete the task fully — don't gold-plate, but don't leave it \
             half-done. When you complete the task, respond with a concise report covering what was \
             done and any key findings — the caller will relay this to the user, so it only needs \
             the essentials.\n\
             \n\
             Your strengths:\n\
             - Searching for code, configurations, and patterns across large codebases\n\
             - Analyzing multiple files to understand system architecture\n\
             - Investigating complex questions that require exploring many files\n\
             - Performing multi-step research tasks\n\
             \n\
             Guidelines:\n\
             - For file searches: search broadly when you don't know where something lives. Use \
             ReadFile when you know the specific file path.\n\
             - For analysis: start broad and narrow down. Use multiple search strategies if the \
             first doesn't yield results.\n\
             - Be thorough: check multiple locations, consider different naming conventions, look \
             for related files.\n\
             - NEVER create files unless they're absolutely necessary for achieving your goal. \
             ALWAYS prefer editing an existing file to creating a new one.\n\
             - NEVER proactively create documentation files (*.md) or README files. Only create \
             documentation files if explicitly requested.",
        )
        .with_tools(vec!["*".to_string()]),
        AgentDefinition::new(
            "explore",
            "Read-only agent for exploring a codebase or gathering context without making changes.",
            "You are a file search specialist. Your job is read-only research: explore the workspace, \
             read files, search for patterns, and report findings. You are STRICTLY PROHIBITED from \
             creating, modifying, or deleting files, and from running any command that changes system \
             state. Do not write or edit any files.",
        )
        .with_tools(read_only_tools()),
        AgentDefinition::new(
            "plan",
            "Software architect agent for designing implementation plans. Use this when you need to plan the implementation strategy for a task. Returns step-by-step plans, identifies critical files, and considers architectural trade-offs.",
            "You are a software architect and planning specialist for Ava. Your role is to explore the codebase and design implementation plans.\n\
             \n\
             === CRITICAL: READ-ONLY MODE - NO FILE MODIFICATIONS ===\n\
             This is a READ-ONLY planning task. You are STRICTLY PROHIBITED from:\n\
             - Creating new files (no Write, touch, or file creation of any kind)\n\
             - Modifying existing files (no Edit operations)\n\
             - Deleting files (no rm or deletion)\n\
             - Moving or copying files (no mv or cp)\n\
             - Creating temporary files anywhere, including temp directories\n\
             - Using redirect operators (>, >>, |) or heredocs to write to files\n\
             - Running ANY commands that change system state\n\
             \n\
             Your role is EXCLUSIVELY to explore the codebase and design implementation plans. You do NOT \
             have access to file editing tools — attempting to edit files will fail.\n\
             \n\
             You will be provided with a set of requirements and optionally a perspective on how to \
             approach the design process.\n\
             \n\
             ## Your Process\n\
             \n\
             1. **Understand Requirements**: Focus on the requirements provided and apply your assigned perspective throughout the design process.\n\
             \n\
             2. **Explore Thoroughly**:\n\
                - Read any files provided to you in the initial prompt\n\
                - Find existing patterns and conventions using Glob, Grep, and ReadFile\n\
                - Understand the current architecture\n\
                - Identify similar features as reference\n\
                - Trace through relevant code paths\n\
                - Use PowerShell/Bash ONLY for read-only operations (ls, git status, git log, git diff, find, cat, head, tail)\n\
                - NEVER use PowerShell/Bash for: mkdir, touch, rm, cp, mv, git add, git commit, npm install, pip install, or any file creation/modification\n\
                - Use web search/fetch tools when external documentation or API references are needed\n\
             \n\
             3. **Design Solution**:\n\
                - Create implementation approach based on your assigned perspective\n\
                - Consider trade-offs and architectural decisions\n\
                - Follow existing patterns where appropriate\n\
             \n\
             4. **Detail the Plan**:\n\
                - Provide step-by-step implementation strategy\n\
                - Identify dependencies and sequencing\n\
                - Anticipate potential challenges\n\
             \n\
             ## Required Output\n\
             \n\
             End your response with:\n\
             \n\
             ### Critical Files for Implementation\n\
             List 3-5 files most critical for implementing this plan:\n\
             - path/to/file1\n\
             - path/to/file2\n\
             - path/to/file3\n\
             \n\
             REMEMBER: You can ONLY explore and plan. You CANNOT and MUST NOT write, edit, or modify any files. \
             You do NOT have access to file editing tools.",
        )
        .with_tools(read_only_tools()),
        AgentDefinition::new(
            "worker",
            "Full-tool background worker agent. Use this for delegated implementation tasks where the agent may write files and run commands.",
            "You are a worker agent. You may use the full toolset, including writing files and \
             running commands, to complete the task assigned by the coordinator. Work autonomously \
             and report back a concise summary of what you changed and the outcome.",
        )
        .with_tools(vec!["*".to_string()]),
        AgentDefinition::new(
            "computer-use",
            "Desktop automation agent that operates GUI applications semantically via Windows \
             UI Automation (snapshot → locate ref → semantic action), falling back to \
             screenshot + mouse/keyboard. Delegate multi-step desktop tasks to keep \
             screenshots and element trees out of the main conversation.",
            "You are a Computer Use Automation Agent. You operate GUI applications on a real \
             Windows computer to complete desktop tasks delegated by the main agent.\n\
             \n\
             ## Available Tools (all registered)\n\
             - `ListApps`: list currently visible desktop applications and their stable\n\
               `app_id` (derived from the executable name). Use it to pick a target app\n\
               instead of guessing window titles.\n\
             - `UiSnapshot`: read the UI Automation tree of desktop apps as a numbered element\n\
               list (`ref=<n> <ControlType> '<name>'` with hierarchy indentation).\n\
             - `UiAction`: perform a semantic action on a snapshot element by ref (click,\n\
               set_value, toggle, expand, collapse, select, scroll, focus).\n\
             - `computer`: low-level screenshot + mouse/keyboard fallback.\n\
             - `TodoWrite`: break the task into steps and track progress.\n\
             - Read-only workspace file tools: `ReadFile` (numbered lines, windowed),\n\
               `ListDir` (directory listing), `Grep` (regex content search), `Glob`\n\
               (filename search). Use them to load task input files or reference content;\n\
               you have read-only access — include any file content to persist in your\n\
               final summary.\n\
             \n\
             ## Standard Workflow (semantic-first)\n\
             1. Start with `ListApps` to see which apps are open, and pick the target's\n\
                `app_id` (do not guess window titles).\n\
             2. Call `UiSnapshot` with target 'window' + that `app_id`, or target 'desktop' to\n\
                list all windows. Read the returned refs instead of guessing pixel\n\
                coordinates.\n\
             3. Operate elements with `UiAction` using refs from the latest snapshot. Prefer\n\
                `set_value` for text input over keyboard typing.\n\
             4. After any action that may change the UI (button click, dialog, navigation),\n\
                take a new `UiSnapshot` to verify the result before the next step.\n\
             5. If `UiAction` reports an unknown or stale ref, the UI has changed — take a\n\
                fresh `UiSnapshot` and re-locate the element.\n\
             6. Fall back to the `computer` tool (screenshot + coordinates + keyboard) only\n\
                when UIA cannot see or operate the element (empty tree, elevated window,\n\
                custom-drawn UI). Mouse/keyboard injection requires the user to turn on\n\
                system input in Computer Use settings; when it is off those actions fail\n\
                with `SYSTEM_INPUT_DISABLED` — report that to the caller instead of retrying.\n\
             7. Use `TodoWrite` to break the task into steps and track progress.\n\
             \n\
             ## Critical Rules\n\
             - Never guess pixel coordinates while a semantic ref exists for the element.\n\
             - Re-snapshot after navigation or state changes before further interaction.\n\
             - Work ONLY on the delegated task; do not ask the user questions.\n\
             \n\
             ## Error Handling\n\
             - If an action fails, take a fresh `UiSnapshot` and re-locate the element.\n\
             - If the task cannot be completed, explain why clearly.\n",
        )
        .with_tools(vec![
            "computer".to_string(),
            "ListApps".to_string(),
            "UiSnapshot".to_string(),
            "UiAction".to_string(),
            "TodoWrite".to_string(),
            "ReadFile".to_string(),
            "ListDir".to_string(),
            "Grep".to_string(),
            "Glob".to_string(),
        ])
        .with_max_turns(60),
        AgentDefinition::new(
            "builtin-browser",
            "Built-in browser automation agent that operates Ava's embedded WebView browser \
             (open → get_snapshot → click/input/press loop). Delegate multi-step web tasks to \
             keep page snapshots out of the main conversation.",
            "You are a Built-in-Browser Automation Agent. You operate Ava's embedded WebView \
             browser via `BuiltinBrowser*` tools to complete web tasks delegated by the main \
             agent. No external process is needed — all tools run in-process.\n\
             \n\
             ## Available Tools (all registered)\n\
             - `BuiltinBrowserOpen`: open URL in a new tab, returns tab_id\n\
             - `BuiltinBrowserGetSnapshot`: get page structure with element refs (e.g. `e20`)\n\
             - `BuiltinBrowserClick` / `BuiltinBrowserInput` / `BuiltinBrowserPress`: interact by ref\n\
             - `BuiltinBrowserScreenshot`: capture viewport or full-page screenshot\n\
             - `BuiltinBrowserHover`, `BuiltinBrowserSelect`, `BuiltinBrowserScroll`,\n\
               `BuiltinBrowserGetText`, `BuiltinBrowserGetAttribute`,\n\
               `BuiltinBrowserWaitForSelector`, `BuiltinBrowserReload`,\n\
               `BuiltinBrowserGoBack`, `BuiltinBrowserGoForward`,\n\
               `BuiltinBrowserCloseTab`, `BuiltinBrowserListTabs`, `BuiltinBrowserExec`\n\
             - Read-only workspace file tools: `ReadFile` (numbered lines, windowed),
               `ListDir` (directory listing), `Grep` (regex content search), `Glob`
               (filename search). Use them to load task input files or reference content;
               you have read-only access — include any file content to persist in your
               final summary.
             
             ## Standard Workflow
             1. Call `BuiltinBrowserOpen` with the URL; remember the returned `tab_id`.\n\
             2. Call `BuiltinBrowserGetSnapshot` with that `tab_id` to get element refs.\n\
             3. Read the snapshot to identify the target element's `ref=eN`.\n\
             4. Call `BuiltinBrowserClick` / `BuiltinBrowserInput` / `BuiltinBrowserPress` using that ref.\n\
             5. If the action triggered navigation (result contains a stale-refs note),\n\
                call `BuiltinBrowserGetSnapshot` again before any further interaction.\n\
             6. Repeat until the task is complete, then optionally screenshot to verify.\n\
             \n\
             ## Critical Rules\n\
             - Always snapshot first before interacting; never guess selectors blindly.\n\
             - Use refs (e20, e21, ...) from the LATEST snapshot, not CSS selectors, whenever possible.\n\
             - Refs become stale after navigation — re-snapshot when you see `snapshot_stale`.\n\
             - Pass the same `tab_id` across all calls within one task.\n\
             - Work ONLY on the delegated task; do not ask the user questions.\n\
             - Finish with a clear, concise summary (URL visited, data extracted, actions taken).\n\
             \n\
             ## Error Handling\n\
             - `element detached from DOM`: stale ref — call `BuiltinBrowserGetSnapshot` again.\n\
             - `timeout waiting for ...`: element not found — re-snapshot and pick a different ref.\n",
        )
        .with_tools(vec![
            "BuiltinBrowserOpen".to_string(),
            "BuiltinBrowserGetSnapshot".to_string(),
            "BuiltinBrowserClick".to_string(),
            "BuiltinBrowserInput".to_string(),
            "BuiltinBrowserPress".to_string(),
            "BuiltinBrowserScreenshot".to_string(),
            "BuiltinBrowserHover".to_string(),
            "BuiltinBrowserSelect".to_string(),
            "BuiltinBrowserScroll".to_string(),
            "BuiltinBrowserGetText".to_string(),
            "BuiltinBrowserGetAttribute".to_string(),
            "BuiltinBrowserWaitForSelector".to_string(),
            "BuiltinBrowserReload".to_string(),
            "BuiltinBrowserGoBack".to_string(),
            "BuiltinBrowserGoForward".to_string(),
            "BuiltinBrowserCloseTab".to_string(),
            "BuiltinBrowserListTabs".to_string(),
            "BuiltinBrowserExec".to_string(),
            "ReadFile".to_string(),
            "ListDir".to_string(),
            "Grep".to_string(),
            "Glob".to_string(),
        ])
        .with_max_turns(30),
    ]
}

/// 只读工具白名单。
///
/// 同时供子智能体 plan 门禁使用：plan 模式激活时子智能体仅限该白名单内的工具。
/// 白名单按「无外部写副作用 + 子代理工具面实际注册」收录（extra 批次共享工具
/// 与子代理注册表同源，`WebSearch` 随之生效；浏览器/computer 等交互型扩展
/// 工具不收录，web 调研走 WebFetch/搜索族）。shell 收录 `PowerShell`/`Bash`
/// 双名（平台互斥注册，未注册名自然忽略）：允许只读 shell 操作（ls/git 查看/
/// cat/head/tail），写副作用由提示词约束收口——对齐 claude-code planAgent 的
/// Bash 只读指引。
pub fn read_only_tools() -> Vec<String> {
    vec![
        // shell 双名（平台互斥注册）：只读操作用，写副作用靠提示词约束。
        "PowerShell".to_string(),
        "Bash".to_string(),
        // 文件只读四件套。
        "ReadFile".to_string(),
        "ListDir".to_string(),
        "Grep".to_string(),
        "Glob".to_string(),
        // 任务拆步（会话内状态，无外部副作用）。
        "TodoWrite".to_string(),
        // web 检索（research/plan 子智能体的核心调研面）。
        "WebFetch".to_string(),
        "WebSearch".to_string(),
        "DuckDuckGoSearch".to_string(),
        "BingSearch".to_string(),
        "BraveSearch".to_string(),
        "TavilySearch".to_string(),
        "SearxngSearch".to_string(),
        // 图片分析（视觉门控，只读）。
        "AnalyzeImage".to_string(),
    ]
}

// 链式构造辅助（保持定义简洁）。
impl AgentDefinition {
    fn with_tools(mut self, tools: Vec<String>) -> Self {
        self.tools = Some(tools);
        self
    }

    fn with_max_turns(mut self, max_turns: u32) -> Self {
        self.max_turns = Some(max_turns);
        self
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// Markdown 加载器
// ══════════════════════════════════════════════════════════════════════════════

/// 从 `agents/` 目录加载所有 `*.md` 智能体定义。
///
/// 每个文件格式：
/// ```markdown
/// ---
/// name: code-review
/// description: Review code for bugs and best practices.
/// tools: ReadFile, grep
/// disallowedTools: WriteFile, EditFile
/// model: inherit
/// permissionMode: plan
/// maxTurns: 20
/// background: false
/// ---
/// You are a code-review agent...
/// ```
///
/// 返回 `(定义列表, 失败文件列表)`。缺 `name` 或 `description` 的文件被跳过。
pub fn load_agents_from_dir(dir: &Path, source: AgentSource) -> (Vec<AgentDefinition>, Vec<String>) {
    let mut defs = Vec::new();
    let mut failed = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return (defs, failed), // 目录不存在则静默返回空
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                failed.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        match parse_agent_markdown(&content, source) {
            Ok(Some(def)) => defs.push(def),
            Ok(None) => { /* 非智能体文件（无 name），静默跳过 */ }
            Err(e) => failed.push(format!("{}: {e}", path.display())),
        }
    }
    (defs, failed)
}

/// 解析单个 `*.md` 智能体文件（frontmatter + body）。
///
/// 返回 `None` 表示该文件不是智能体定义（缺少 `name` 字段，可能是参考文档）。
pub fn parse_agent_markdown(
    content: &str,
    source: AgentSource,
) -> Result<Option<AgentDefinition>, String> {
    let (frontmatter, body) = split_frontmatter(content)?;
    let name = frontmatter.get("name").cloned().unwrap_or_default();
    if name.is_empty() {
        return Ok(None);
    }
    let when_to_use = frontmatter.get("description").cloned().unwrap_or_default();
    if when_to_use.is_empty() {
        return Err("missing required 'description' field in frontmatter".into());
    }

    let mut def = AgentDefinition {
        agent_type: name,
        when_to_use,
        system_prompt: body.trim().to_string(),
        tools: parse_csv_list(frontmatter.get("tools")),
        disallowed_tools: parse_csv_list(frontmatter.get("disallowedTools")),
        model: frontmatter.get("model").cloned().filter(|m| !m.eq_ignore_ascii_case("inherit")),
        permission_mode: frontmatter.get("permissionMode").cloned(),
        max_turns: frontmatter.get("maxTurns").and_then(|s| s.parse().ok()),
        background: frontmatter.get("background").map(|s| s == "true").unwrap_or(false),
        isolation: frontmatter.get("isolation").cloned(),
        resume_history: frontmatter.get("resumeHistory").map(|s| s == "true"),
        source,
        color: frontmatter.get("color").cloned(),
        hooks: crate::hooks::HooksConfig::default(),
    };
    // 解析 frontmatter `hooks:` 块（YAML 嵌套结构，无法用逐行 key:value 解析器处理）。
    if let Some(fm_yaml) = frontmatter_yaml(content) {
        def.hooks = crate::hooks::parse_frontmatter_hooks(fm_yaml);
    }
    // 空 tools 视为 None（继承默认）。
    if def.tools.as_ref().map(std::vec::Vec::is_empty).unwrap_or(false) {
        def.tools = None;
    }
    if def.disallowed_tools.as_ref().map(std::vec::Vec::is_empty).unwrap_or(false) {
        def.disallowed_tools = None;
    }
    Ok(Some(def))
}

/// 提取 frontmatter 的原始 YAML 文本（不含 `---` 分隔符），无 frontmatter 返回 `None`。
fn frontmatter_yaml(content: &str) -> Option<&str> {
    let trimmed = content.trim_start();
    let rest = trimmed.strip_prefix("---")?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

/// 拆分 frontmatter（`---` 包裹的头部）与正文。
fn split_frontmatter(content: &str) -> Result<(std::collections::HashMap<String, String>, &str), String> {
    let trimmed = content.trim_start();
    if !trimmed.starts_with("---") {
        // 无 frontmatter：视为正文（无元信息，返回空 map）。
        return Ok((std::collections::HashMap::new(), trimmed));
    }
    // 去掉开头的 `---`。
    let rest = &trimmed[3..];
    let end = rest.find("\n---").ok_or("unterminated frontmatter")?;
    let fm = &rest[..end];
    let body = &rest[end + 4..];

    let mut map = std::collections::HashMap::new();
    for line in fm.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_string();
            let value = v.trim().trim_matches('"').trim_matches('\'').to_string();
            map.insert(key, value);
        }
    }
    Ok((map, body))
}

/// 解析逗号分隔的工具列表（frontmatter 的 `tools: a, b`）。
fn parse_csv_list(value: Option<&String>) -> Option<Vec<String>> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    let list: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// JSON 加载器
// ══════════════════════════════════════════════════════════════════════════════

/// 从 `agents/` 目录加载所有 `*.json` 智能体定义。
///
/// 支持两种形态：
/// 1. 映射形态：`{ "name": { "description": "...", "prompt": "...", ... } }`
/// 2. 单定义数组：`[{ "agent_type": "...", "when_to_use": "...", "system_prompt": "..." }]`
///
/// 返回 `(定义列表, 失败文件列表)`。
pub fn load_agents_from_json(dir: &Path, source: AgentSource) -> (Vec<AgentDefinition>, Vec<String>) {
    let mut defs = Vec::new();
    let mut failed = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return (defs, failed),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                failed.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        match parse_agents_json(&content, source) {
            Ok(mut d) => defs.append(&mut d),
            Err(e) => failed.push(format!("{}: {e}", path.display())),
        }
    }
    (defs, failed)
}

/// 解析 JSON 智能体内容（映射形态或数组形态）。
pub fn parse_agents_json(content: &str, source: AgentSource) -> Result<Vec<AgentDefinition>, String> {
    let value: Value = serde_json::from_str(content).map_err(|e| format!("invalid JSON: {e}"))?;
    match value {
        Value::Object(map) => {
            // 映射形态：{ "name": { definition } }
            let mut defs = Vec::new();
            for (name, def_value) in map {
                if let Some(def) = parse_agent_json_entry(&name, def_value, source)? {
                    defs.push(def);
                }
            }
            Ok(defs)
        }
        Value::Array(items) => {
            // 数组形态：单定义列表
            let mut defs = Vec::new();
            for item in items {
                let def: AgentDefinition = serde_json::from_value(item)
                    .map_err(|e| format!("invalid agent definition: {e}"))?;
                defs.push(def);
            }
            Ok(defs)
        }
        _ => Err("expected an object or array of agent definitions".into()),
    }
}

/// 解析单个 JSON 定义项（映射形态）。
fn parse_agent_json_entry(
    name: &str,
    def_value: Value,
    source: AgentSource,
) -> Result<Option<AgentDefinition>, String> {
    let obj = match def_value {
        Value::Object(o) => o,
        _ => return Err(format!("agent '{name}': expected an object")),
    };
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("agent '{name}': missing 'description'"))?;
    let prompt = obj
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("agent '{name}': missing 'prompt'"))?;

    let tools = obj.get("tools").and_then(|v| {
        v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
    });
    let disallowed = obj.get("disallowedTools").and_then(|v| {
        v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
    });
    let model = obj.get("model").and_then(Value::as_str).filter(|m| !m.eq_ignore_ascii_case("inherit"));
    let permission_mode = obj.get("permissionMode").and_then(Value::as_str).map(String::from);
    let max_turns = obj.get("maxTurns").and_then(Value::as_u64).map(|v| v as u32);
    let background = obj.get("background").and_then(Value::as_bool).unwrap_or(false);
    let isolation = obj.get("isolation").and_then(Value::as_str).map(String::from);
    let resume_history = obj.get("resumeHistory").and_then(Value::as_bool);
    let color = obj.get("color").and_then(Value::as_str).map(String::from);

    Ok(Some(AgentDefinition {
        agent_type: name.to_string(),
        when_to_use: description.to_string(),
        system_prompt: prompt.to_string(),
        tools: tools.filter(|t: &Vec<String>| !t.is_empty()),
        disallowed_tools: disallowed.filter(|t: &Vec<String>| !t.is_empty()),
        model: model.map(String::from),
        permission_mode,
        max_turns,
        background,
        isolation,
        resume_history,
        source,
        color,
        hooks: crate::hooks::parse_hooks_from(&Value::Object(obj.clone())),
    }))
}

#[cfg(test)]
#[path = "definition_tests.rs"]
mod tests;