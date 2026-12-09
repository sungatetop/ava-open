//! system_prompt 分节拼接（assembly 子模块）：harness 路径每 run 重建一次
//! 生产面分节。
//!
//! 分节顺序（改动时保持稳定，下游提示词测试锚定该次序）：
//!
//! 1. `agent_prompt`（绑定智能体编译产物）或 `default_system_prompt`——前者置首
//! 2. environment（workspace/平台/模型事实，每次 assemble 现算）
//! 3. tools（Available tools / Guidelines 分节，激活工具 prompt 贡献注入，
//!    设计 `docs/ava-harness/design/ava-harness-tool-registration-alignment.md` §5.6 G7）
//! 4. 文件引用（`#path` 文件引用使用指引，恒注入；读取手段不绑定特定工具，
//!    语义源自 dsh `FILE_REFERENCE_PROMPT` 并放宽）
//! 5. 工具发现（发现式装配的 `using_tools_section`，延迟池实际生效时注入）
//! 6. runtimes（[`crate::runtimes::runtimes_info_section`]，未就绪不注入）
//! 7. memory 目录（[`memory_directory_section`]：项目级 + 系统级全局库路径）
//!
//! 注：goal / plan / swarm 模式已迁移为状态型 system-reminder（提醒总线，
//! 提交 2）；skills 目录 / instructions（AGENTS.md 链）/ memory 索引已迁移为
//! 基线型 reminder source（提交 3，内容更新靠 digest 刷新）——见
//! `docs/ava-harness/design/ava-system-reminder-injection-design.md` §3.3。分节文本逐字
//! 一致即可，顺序差异仅影响拼接次序（非契约）；harness 路径每 run 装配一次。

use std::path::Path;

use ava_harness::tools::prompt_vars::{interpolate, PromptVarError};
use ava_harness::tools::{default_system_prompt, environment_section_with, environment_vars};

use super::AssemblyInput;

/// 提示词分节依赖（由 [`super::assemble`] 从 `AssemblyDeps` 借用构造）。
pub struct PromptDeps<'a> {
    /// 会话默认模型（`provider:model`；environment 分节展示用，传完整标识）。
    pub default_model: &'a str,
    /// 会话数据根（runtimes 探测）。
    pub data_dir: &'a Path,
    /// 工具发现指引（发现式装配）：`using_tools_section` 预渲染分节，`None` =
    /// 不注入（Off 模式；与全量直出历史行为一致）。由 `assemble` 按模式构造。
    pub tool_discovery: Option<String>,
    /// 记忆目录分节（[`memory_directory_section`] 预渲染），`None` = 不注入。
    /// 由 `assemble` 从 data_dir + 会话 workspace 解析构造。
    pub memory_section: Option<String>,
}

/// 激活工具的 prompt 贡献（G7，对齐 pi `toolSnippets` / `promptGuidelines`
/// 入参面）：由 [`super::assemble`] 从激活集逐项构造。
pub struct ToolPromptInfo {
    pub name: String,
    /// `AgentTool::prompt_snippet()`：Available tools 分节一行简介。
    pub snippet: Option<String>,
    /// `AgentTool::prompt_guidelines()`：Guidelines 分节 bullets。
    pub guidelines: Vec<String>,
}

/// 拼接产物：完整 system_prompt + 分节 1 锚点。
#[derive(Debug)]
pub struct SystemPromptOut {
    pub prompt: String,
    /// 分节 1（agent 提示词 / 默认提示词插值后）字节长度。尾部起点 =
    /// `agent_section1_len + 2`（分节间 `\n\n` 分隔符）；turn 级 agent_prompt
    /// 重组合按此拆分「分节 1 插值 + 缓存尾部」。
    pub agent_section1_len: usize,
}

/// 分节拼接 system_prompt；`tools` 为激活集的 prompt 贡献（工具分节参数注入）。
///
/// 变量注册（§3.4 严格插值）：入口构造一次 [`environment_vars`] 注册表，
/// 分节 1（agent 提示词 / 默认提示词）与环境分节经同一 `interpolate` 校验
/// 插值——自定义 agent 模板可引用 `{{cwd}}` 等系统事实变量，引用未注册变量
/// 一律装配失败（fail-fast）。其余分节为代码构造字面量（源头在 Rust 源码
/// 可审计），git 快照等运行时数据不进扫描面。
pub fn build_system_prompt(
    deps: &PromptDeps<'_>,
    input: &AssemblyInput,
    tools: &[ToolPromptInfo],
) -> Result<SystemPromptOut, PromptVarError> {
    let vars = environment_vars(
        &input.workspace_path.to_string_lossy(),
        input.model.as_deref().unwrap_or(deps.default_model),
    )?;
    let mut sections = vec![interpolate(&section_agent(input), &vars)?];
    let agent_section1_len = sections[0].len();
    sections.push(environment_section_with(&vars)?);
    if let Some(tools) = section_tools(tools) {
        sections.push(tools);
    }
    sections.push(section_file_reference());
    if let Some(discovery) = &deps.tool_discovery {
        sections.push(discovery.clone());
    }
    if let Some(runtimes) = crate::runtimes::runtimes_info_section(deps.data_dir) {
        sections.push(runtimes);
    }
    if let Some(memory) = &deps.memory_section {
        sections.push(memory.clone());
    }
    Ok(SystemPromptOut {
        prompt: sections.join("\n\n"),
        agent_section1_len,
    })
}

/// 重组合分节 1（turn 级 agent_prompt 变更时使用）：按新 agent_prompt 插值
/// 出分节 1（变量注册表与 [`build_system_prompt`] 同口径），供宿主与装配期
/// 缓存的尾部拼接。插值失败（未注册变量）返回 Err——refresh 侧 fail-open
/// 保留装配期提示词，下一 run 装配期 fail-fast 兜底。
pub fn recompose_section1(
    workspace_path: &Path,
    model: Option<&str>,
    default_model: &str,
    agent_prompt: Option<&str>,
) -> Result<String, PromptVarError> {
    let vars = environment_vars(
        &workspace_path.to_string_lossy(),
        model.unwrap_or(default_model),
    )?;
    let section = match agent_prompt {
        Some(agent_prompt) => agent_prompt.to_string(),
        None => default_system_prompt(),
    };
    interpolate(&section, &vars)
}

/// 分节 1：绑定智能体提示词优先，缺省回退默认提示词。
fn section_agent(input: &AssemblyInput) -> String {
    match &input.agent_prompt {
        Some(agent_prompt) => agent_prompt.clone(),
        None => default_system_prompt(),
    }
}

/// 分节 3：工具面（G7，渲染规则对齐 pi `buildSystemPrompt`）：
/// 「Available tools」逐行列出有 snippet 的激活工具（无 snippet 省略，对齐
/// pi「Custom tools are omitted from that section when this is not provided」，
/// snippet 归一为单行）；「Guidelines」汇总激活工具 guidelines bullets（trim
/// 去重保序，对齐 pi `addGuideline`）。全无贡献时整节省略（ava 默认提示词本
/// 无工具分节，不注入 `(none)` 噪声）。
fn section_tools(tools: &[ToolPromptInfo]) -> Option<String> {
    let mut visible: Vec<String> = Vec::new();
    for tool in tools {
        let Some(snippet) = &tool.snippet else {
            continue;
        };
        let one_line = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.is_empty() {
            continue;
        }
        visible.push(format!("- {}: {one_line}", tool.name));
    }
    let mut seen = std::collections::HashSet::new();
    let guidelines: Vec<String> = tools
        .iter()
        .flat_map(|tool| &tool.guidelines)
        .filter_map(|guideline| {
            let normalized = guideline.trim();
            (!normalized.is_empty() && seen.insert(normalized.to_string()))
                .then(|| format!("- {normalized}"))
        })
        .collect();
    if visible.is_empty() && guidelines.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    if !visible.is_empty() {
        lines.push("Available tools:".to_string());
        lines.append(&mut visible);
    }
    if !guidelines.is_empty() {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push("Guidelines:".to_string());
        lines.extend(guidelines);
    }
    Some(lines.join("\n"))
}

/// 分节 4：文件引用指引（`#path` token 使用说明）。恒注入：引用的读取手段
/// 不绑定特定工具（文本可 ReadFile，shell 命令、图像等其他类型由 Agent 结合
/// 可用工具自行选择），故不依赖工具面形态（dsh 仅在有 `read` 工具时装载，
/// ava 工具面更丰富，放宽为恒注入）。
fn section_file_reference() -> String {
    "## File References\n\n\
     用户消息中可能包含以 `#` 开头的文件/目录引用：`#相对/路径.md`；路径含空格时写作 \
     `#\"path with spaces\"`；以 `/` 结尾表示目录。相对路径基于当前工作区根；绝对路径\
     直接指向主机上的文件/目录（须位于工作区或已授权目录内）。\n\n\
     引用即用户显式指定的上下文：按需读取被引用的文件——读取手段不限于 ReadFile，\
     其他类型（图像/二进制等）结合可用工具自行选择合适方式；目录引用可先列出其内容\
     再按需深入；未被引用的文件不要主动展开读取。"
        .to_string()
}

/// 分节 7：记忆目录（工作区记忆库落点 + 读取/检索工具指引）。路径经
/// `MemoryPaths::resolve_in/global_in` 同口径解析（工具面与 slot 注入一致）；项目级
/// 解析失败整节省略，全局库失败仅省略该行。
pub fn memory_directory_section(
    partition: &ava_harness::transcript::UserPartition,
    workspace: &Path,
) -> Option<String> {
    let project = ava_harness::memory::MemoryPaths::resolve_in(partition, workspace, None).ok()?;
    let mut body = String::from("## Memory\n\nLong-term memory directories for this workspace:\n");
    body.push_str(&format!(
        "- Project memory (this workspace): {}\n",
        project.root.display()
    ));
    if let Ok(global) = ava_harness::memory::MemoryPaths::global_in(partition) {
        body.push_str(&format!(
            "- Global user memory (shared across all workspaces): {}\n",
            global.root.display()
        ));
    }
    body.push_str(
        "\nIndex lines from `MEMORY.md` are injected into the conversation automatically. \
         Read a memory in full with `ReadMemory`, search memory bodies with `memory_search`, \
         and save cross-session facts with `SaveMemory` (scope \"system\" for global \
         user-level facts).\n",
    );
    Some(body)
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
