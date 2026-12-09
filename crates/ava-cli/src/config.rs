//! CLI 参数解析与运行配置持久化。
//!
//! 使用 `clap` derive 解析全部 flags 与子命令（config / doctor），
//! 供应商/模型等运行配置持久化到 `<data_dir>/projects/<project-dir>/settings.json`，
//! 重启 / `--resume` 时恢复；显式传入的选项优先生效并被写回。

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "ava", version, about = "A CLI with a subcommand and slash-command surface", long_about = None)]
pub struct CliArgs {
    // ── 位置参数 ──────────────────────────────────────────────
    /// 用户 prompt（有值且无 -p 时进入 REPL 并以该 prompt 作为首条消息）
    pub prompt: Option<String>,

    // ── 核心 Flags ────────────────────────────────────────────
    /// 非交互打印模式（仅 --print 配合 prompt 输出后退出）
    #[arg(short = 'p', long = "print")]
    pub print: bool,

    /// 继续当前目录下最近一次会话
    #[arg(short = 'c', long = "continue", conflicts_with = "resume")]
    pub continue_: bool,

    /// 按 sessionId 恢复会话；不传值时打开交互选择器
    #[arg(short = 'r', long = "resume")]
    pub resume: Option<Option<String>>,

    /// 恢复时新建 sessionId 而非复用原始值
    #[arg(long = "fork-session")]
    pub fork_session: bool,

    /// 输出格式（仅 --print 有效）：text / json / stream-json
    #[arg(long = "output-format", default_value = "text", value_parser = ["text", "json", "stream-json"])]
    pub output_format: String,

    // ── 模型 / Provider ───────────────────────────────────────
    /// 模型名（别名或全名）
    #[arg(long)]
    pub model: Option<String>,

    /// 采样温度
    #[arg(long)]
    pub temperature: Option<f32>,

    /// 思考模式开关：on / off（对应 DeepSeek V4 thinking.type）
    #[arg(long = "thinking", value_parser = ["on", "off"])]
    pub thinking: Option<String>,

    /// 思考强度：low / high / max（对应 DeepSeek reasoning_effort）
    #[arg(long = "reasoning-effort", value_parser = ["low", "high", "max"])]
    pub reasoning_effort: Option<String>,

    /// Provider 端点 URL
    #[arg(long = "base-url")]
    pub base_url: Option<String>,

    /// API 密钥
    #[arg(long = "api-key")]
    pub api_key: Option<String>,

    // ── 会话 / 持久化 ─────────────────────────────────────────
    /// 使用指定会话 ID
    #[arg(long = "session-id")]
    pub session_id: Option<String>,

    /// 禁用会话持久化（仅 --print 有效）
    #[arg(long = "no-session-persistence")]
    pub no_session_persistence: bool,

    /// 工作目录（默认 .）
    #[arg(long, default_value = ".")]
    pub workspace: PathBuf,

    /// 会话数据目录（默认 ~/.ava-ai，可用 AVA_HOME 覆盖）
    #[arg(long = "data-dir")]
    pub data_dir: Option<PathBuf>,

    // ── 权限 ──────────────────────────────────────────────────
    /// 权限模式
    #[arg(long = "permission-mode", value_parser = ["default", "acceptEdits", "bypassPermissions", "plan"])]
    pub permission_mode: Option<String>,

    /// 绕过所有权限检查
    #[arg(long = "dangerously-skip-permissions")]
    pub dangerously_skip_permissions: bool,

    // ── 工具控制 ──────────────────────────────────────────────
    /// 指定可用工具集："" 全禁, "default" 全量, 或逗号/空格分隔的工具名列表
    #[arg(long)]
    pub tools: Option<String>,

    /// 仅允许指定工具（逗号/空格分隔）
    #[arg(long = "allowed-tools", alias = "allowedTools")]
    pub allowed_tools: Option<String>,

    /// 拒绝指定工具（逗号/空格分隔）
    #[arg(long = "disallowed-tools", alias = "disallowedTools")]
    pub disallowed_tools: Option<String>,

    /// 追加权限规则（可多次）：`<behavior>:<tool>[:<pattern|glob>]`
    /// 如 `deny:PowerShell:rm -rf *`、`ask:EditFile:src/**`、`allow:ReadFile`
    #[arg(long = "permission-rule", alias = "permissionRule")]
    pub permission_rules: Vec<String>,

    // ── 系统提示 ──────────────────────────────────────────────
    /// 覆盖默认系统提示词
    #[arg(long = "system-prompt")]
    pub system_prompt: Option<String>,

    /// 追加到默认系统提示词
    #[arg(long = "append-system-prompt")]
    pub append_system_prompt: Option<String>,

    /// 从文件加载并追加到默认系统提示词
    #[arg(long = "append-system-prompt-file")]
    pub append_system_prompt_file: Option<PathBuf>,

    // ── 工作目录 ──────────────────────────────────────────────
    /// 追加额外可读写目录（可多次）
    #[arg(long = "add-dir", num_args = 1..)]
    pub add_dir: Vec<PathBuf>,

    // ── 代理 / 子代理 ─────────────────────────────────────────
    /// 指定当前会话使用的 agent
    #[arg(long)]
    pub agent: Option<String>,

    /// 通过 JSON 动态定义子代理
    #[arg(long)]
    pub agents: Option<String>,

    /// 追加到每个子代理系统提示词（仅 -p）
    #[arg(long = "append-subagent-system-prompt")]
    pub append_subagent_system_prompt: Option<String>,

    // ── 模式 / 权限 ───────────────────────────────────────────
    /// 将 bypassPermissions 加入 Shift+Tab 模式循环而不直接启用
    #[arg(long = "allow-dangerously-skip-permissions")]
    pub allow_dangerously_skip_permissions: bool,

    /// 极简模式：跳过 hooks/skills/plugins/MCP 自动发现
    #[arg(long)]
    pub bare: bool,

    /// 后台运行会话（不适用于 -p）
    #[arg(short = 'b', long = "bg", alias = "background")]
    pub bg: bool,

    // ── 模型 / 能力 ───────────────────────────────────────────
    /// 模型努力程度：low/medium/high/xhigh/max
    #[arg(long)]
    pub effort: Option<String>,

    /// 主模型不可用时回退模型（逗号分隔）
    #[arg(long = "fallback-model")]
    pub fallback_model: Option<String>,

    /// 单条工具结果最大字符数（超出裁剪，默认 30000）
    #[arg(long = "max-tool-result-chars")]
    pub max_tool_result_chars: Option<u32>,

    /// Beta header（仅 API key 用户）
    #[arg(long)]
    pub betas: Option<String>,

    /// 启用 advisor 工具（模型别名或完整 ID）
    #[arg(long)]
    pub advisor: Option<String>,

    /// 启用 Chrome 浏览器集成
    #[arg(long)]
    pub chrome: bool,

    /// 创建云端 web 会话（暂缓）
    #[arg(long)]
    pub cloud: Option<String>,

    // ── 调试 ──────────────────────────────────────────────────
    /// 调试类别过滤（如 "api,hooks"）
    #[arg(long)]
    pub debug_categories: Option<String>,

    /// 写调试日志到指定文件
    #[arg(long = "debug-file")]
    pub debug_file: Option<PathBuf>,

    /// 禁用所有 skills 与 slash 命令
    #[arg(long = "disable-slash-commands")]
    pub disable_slash_commands: bool,

    // ── Turn 控制 ─────────────────────────────────────────────
    /// 非交互模式最大 agentic turn 数；未指定时不限制。
    #[arg(long = "max-turns")]
    pub max_turns: Option<u32>,

    /// 每轮最大输出 token
    #[arg(long = "max-tokens", default_value_t = 4096)]
    pub max_tokens: u32,

    /// JSON Schema 结构化输出校验
    #[arg(long = "json-schema")]
    pub json_schema: Option<String>,

    /// 最大花费（美元），超过后停止
    #[arg(long = "max-budget-usd")]
    pub max_budget_usd: Option<f64>,

    /// 上下文压缩阈值（提示侧 token 数），超过后自动压缩历史
    #[arg(long = "context-token-threshold")]
    pub context_token_threshold: Option<u32>,

    // ── 调试 ──────────────────────────────────────────────────
    /// 启用调试模式
    #[arg(short = 'd', long = "debug")]
    pub debug: bool,

    /// 详细输出
    #[arg(long = "verbose")]
    pub verbose: bool,

    // ── 暂缓项（声明但不实现） ────────────────────────────────
    /// MCP 配置文件（声明，暂缓实现）
    #[arg(long = "mcp-config")]
    pub mcp_config: Option<String>,

    /// 额外设置文件或 JSON 字符串（声明，暂缓实现）
    #[arg(long)]
    pub settings: Option<String>,

    // ── 子命令 ────────────────────────────────────────────────
    #[command(subcommand)]
    pub command: Option<CliCommand>,
}

#[derive(Subcommand, Debug)]
pub enum CliCommand {
    /// 查看运行时配置
    Config,
    /// 检查安装与环境健康状态
    Doctor,
    /// 更新到最新版本
    Update,
    /// 安装或重装二进制（可指定版本）
    Install {
        /// 版本号，如 2.1.118 / stable / latest
        version: Option<String>,
    },
    /// 账号认证（login/logout/status）
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    /// 配置 MCP 服务器
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// 管理插件
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// 管理技能
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// 清除项目本地状态
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// 列出后台/本地会话
    Agents {
        /// 仅显示该目录下的会话
        #[arg(long = "cwd")]
        cwd: Option<PathBuf>,
        /// 以 JSON 数组输出
        #[arg(long)]
        json: bool,
        /// 包含已完成的会话
        #[arg(long)]
        all: bool,
    },
    /// 打印后台会话近期输出
    Logs {
        /// 会话 ID
        id: String,
    },
    /// 移除后台会话
    Rm {
        /// 会话 ID
        id: String,
    },
    /// 停止后台会话
    Stop {
        /// 会话 ID
        id: String,
    },
    /// 自动模式规则
    AutoMode {
        #[command(subcommand)]
        action: AutoModeAction,
    },
    /// 生成长效 OAuth token（需订阅，暂缓）
    SetupToken,
    /// 启动远程控制服务器（暂缓）
    RemoteControl,
    /// 运行 ultrareview（需 Anthropic 云服务，暂缓）
    Ultrareview {
        /// 目标
        target: Option<String>,
        /// 原始 JSON 输出
        #[arg(long)]
        json: bool,
    },
    /// 自托管网关服务器（暂缓）
    Gateway {
        /// 网关配置文件
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// 附加到后台会话（暂缓）
    Attach {
        /// 会话 ID
        id: String,
    },
    /// 重启后台会话（暂缓）
    Respawn {
        /// 会话 ID
        id: String,
    },
    /// 后台 supervisor 状态/停止（暂缓）
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
}

/// auth 子动作。
#[derive(Subcommand, Debug)]
pub enum AuthAction {
    /// 登录 Anthropic 账号
    Login {
        #[arg(long)]
        console: bool,
        #[arg(long)]
        sso: bool,
    },
    /// 登出
    Logout,
    /// 显示认证状态（JSON）
    Status {
        #[arg(long)]
        text: bool,
    },
}

/// mcp 子动作。
#[derive(Subcommand, Debug)]
pub enum McpAction {
    /// 列出已配置的 MCP 服务器
    List,
    /// 获取单个服务器配置
    Get {
        /// 服务器名
        name: String,
    },
    /// 新增/覆盖服务器
    Add {
        /// 服务器名
        name: String,
        /// 命令
        #[arg(long)]
        command: Option<String>,
        /// 参数
        #[arg(long)]
        args: Option<String>,
        /// URL（HTTP 传输）
        #[arg(long)]
        url: Option<String>,
        /// 环境变量 KEY=VALUE（可多次）
        #[arg(long = "env")]
        env: Vec<String>,
    },
    /// 合并更新服务器
    Set {
        /// 服务器名
        name: String,
        /// 变更 JSON
        changes: String,
    },
    /// 删除服务器
    Remove {
        /// 服务器名
        name: String,
    },
    /// 登录 MCP 服务器 OAuth（暂缓）
    Login {
        /// 服务器名
        name: String,
    },
    /// 清除 MCP 服务器 OAuth 凭据（暂缓）
    Logout {
        /// 服务器名
        name: String,
    },
}

/// plugin 子动作。
#[derive(Subcommand, Debug)]
pub enum PluginAction {
    /// 安装插件
    Install {
        /// 插件标识
        spec: String,
    },
    /// 列出已安装插件
    List,
    /// 移除插件
    Remove {
        /// 插件标识
        spec: String,
    },
}

/// skill 子动作。
#[derive(Subcommand, Debug)]
pub enum SkillAction {
    /// 列出已安装技能
    List,
    /// 启用技能
    Enable {
        /// 技能名
        name: String,
    },
    /// 禁用技能
    Disable {
        /// 技能名
        name: String,
    },
}

/// project 子动作。
#[derive(Subcommand, Debug)]
pub enum ProjectAction {
    /// 清除项目本地状态
    Purge {
        /// 项目路径（省略则交互选择）
        #[arg(default_value = ".")]
        path: PathBuf,
        /// 预览而不删除
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// 跳过确认
        #[arg(short = 'y', long = "yes")]
        yes: bool,
        /// 清除所有项目
        #[arg(long)]
        all: bool,
    },
}

/// auto-mode 子动作。
#[derive(Subcommand, Debug)]
pub enum AutoModeAction {
    /// 输出内置默认分类规则 JSON
    Defaults {
        /// 只输出 label 前缀匹配的规则
        #[arg(long)]
        label: Option<String>,
    },
    /// 重置 autoMode 配置
    Reset {
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
}

/// daemon 子动作。
#[derive(Subcommand, Debug)]
pub enum DaemonAction {
    /// 打印 supervisor 状态
    Status,
    /// 停止 supervisor
    Stop {
        #[arg(long)]
        any: bool,
        #[arg(long = "keep-workers")]
        keep_workers: bool,
    },
}

/// 持久化的供应商/模型运行配置。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SavedSettings {
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub max_turns: Option<u32>,
}

impl Default for SavedSettings {
    fn default() -> Self {
        Self {
            base_url: Some("http://127.0.0.1/v1".to_string()),
            api_key: None,
            // P2-d-3：不再默认失效的硬编码模型；model 缺失时 from_args 显式报错。
            model: None,
            temperature: None,
            max_tokens: None,
            max_turns: None,
        }
    }
}

impl SavedSettings {
    /// settings.json 路径：`<data_dir>/projects/<project-dir>/settings.json`。
    pub fn path_for(data_dir: &std::path::Path, workspace: &std::path::Path) -> PathBuf {
        let canon = ava_harness::transcript::canonical_workspace_root(workspace);
        let project = ava_harness::transcript::project_dir_for(&canon);
        data_dir.join("projects").join(project).join("settings.json")
    }

    /// 从磁盘加载（不存在则返回默认）。
    pub fn load(data_dir: &std::path::Path, workspace: &std::path::Path) -> Self {
        let path = Self::path_for(data_dir, workspace);
        std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// 写回磁盘（创建目录）。
    pub fn save(&self, data_dir: &std::path::Path, workspace: &std::path::Path) -> std::io::Result<()> {
        let path = Self::path_for(data_dir, workspace);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, bytes)
    }
}

/// 完全解析后的运行时配置。
#[derive(Debug, Clone)]
pub struct CliConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub workspace: PathBuf,
    pub data_dir: PathBuf,
    pub resume: bool,
    pub resume_session_id: Option<String>,
    pub fork_session: bool,
    pub output_format: String,
    pub no_session_persistence: bool,
    /// 单次用户输入内最大「模型↔工具」续轮数；`None` 表示不限制。
    pub max_turns: Option<u32>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    /// 思考模式开关（`on` / `off`；`None` 跟随模型默认）。
    pub thinking: Option<String>,
    /// 思考强度档位（`low` / `high` / `max`；`None` 跟随模型默认）。
    pub reasoning_effort: Option<String>,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub permission_mode: Option<String>,
    pub dangerously_skip_permissions: bool,
    pub tools: Option<String>,
    pub allowed_tools: Option<String>,
    pub disallowed_tools: Option<String>,
    pub permission_rules: Vec<String>,
    pub json_schema: Option<String>,
    pub max_budget_usd: Option<f64>,
    pub debug: bool,
    pub verbose: bool,
    pub prompt: Option<String>,
    pub print: bool,
    pub session_id: Option<String>,
    pub bare: bool,
    /// 已解析的 `--add-dir` 值，待接线；消费逻辑接入前允许暂未读取。
    #[allow(dead_code)]
    pub add_dir: Vec<PathBuf>,
    /// 已解析的 `--append-system-prompt-file` 值，待接线。
    #[allow(dead_code)]
    pub append_system_prompt_file: Option<PathBuf>,
    pub agent: Option<String>,
}

/// 默认数据目录。
fn default_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AVA_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".ava-ai")
}

impl CliConfig {
    /// 从 clap 解析的 args 合并持久化配置后构造运行配置。
    pub fn from_args(args: CliArgs) -> Self {
        let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
        let workspace = ava_harness::transcript::canonical_workspace_root(&args.workspace);

        // 加载持久化 settings
        let saved = SavedSettings::load(&data_dir, &workspace);

        let base_url = args.base_url.unwrap_or_else(|| {
            saved.base_url.clone().unwrap_or_else(|| "http://127.0.0.1/v1".to_string())
        });
        let api_key = args.api_key.unwrap_or_else(|| saved.api_key.clone().unwrap_or_default());
        // P2-d-3：模型解析链 args → settings → env `AVA_DEFAULT_MODEL`；全空明确报错，
        // 不再静默回退失效的硬编码模型。
        let model = args.model.unwrap_or_else(|| {
            saved.model.clone().unwrap_or_else(|| {
                match std::env::var("AVA_DEFAULT_MODEL") {
                    Ok(m) if !m.trim().is_empty() => m,
                    _ => {
                        eprintln!(
                            "error: 未配置模型：请用 --model 指定，先在设置中保存默认模型，\
                             或设置环境变量 AVA_DEFAULT_MODEL"
                        );
                        std::process::exit(1);
                    }
                }
            })
        });
        let temperature = args.temperature.or(saved.temperature);
        let max_tokens = args.max_tokens;

        // 写回合并后的 settings
        let merged_settings = SavedSettings {
            base_url: Some(base_url.clone()),
            api_key: Some(api_key.clone()),
            model: Some(model.clone()),
            temperature,
            max_tokens: Some(max_tokens),
            max_turns: args.max_turns,
        };
        if let Err(e) = merged_settings.save(&data_dir, &workspace) {
            eprintln!("[warn] 保存运行配置失败: {e}");
        }

        // 解析 resume 参数
        let resume = args.continue_ || args.resume.is_some();
        let resume_session_id = args.resume.clone().and_then(|r| r);

        Self {
            base_url,
            api_key,
            model,
            workspace,
            data_dir,
            resume,
            resume_session_id,
            fork_session: args.fork_session,
            output_format: args.output_format,
            no_session_persistence: args.no_session_persistence,
            max_turns: args.max_turns,
            max_tokens,
            temperature,
            thinking: args.thinking,
            reasoning_effort: args.reasoning_effort,
            system_prompt: args.system_prompt,
            append_system_prompt: args.append_system_prompt,
            permission_mode: args.permission_mode,
            dangerously_skip_permissions: args.dangerously_skip_permissions,
            tools: args.tools,
            allowed_tools: args.allowed_tools,
            disallowed_tools: args.disallowed_tools,
            permission_rules: args.permission_rules,
            json_schema: args.json_schema,
            max_budget_usd: args.max_budget_usd,
            debug: args.debug,
            verbose: args.verbose,
            prompt: args.prompt,
            print: args.print,
            session_id: args.session_id,
            bare: args.bare,
            add_dir: args.add_dir,
            append_system_prompt_file: args.append_system_prompt_file,
            agent: args.agent,
            // --fallback-model / --context-token-threshold /
            // --max-tool-result-chars 在最小宿主下接受但忽略（LoopConfig 无对应位）。
        }
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
