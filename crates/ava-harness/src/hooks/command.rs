//! 生命周期钩子执行器。
//!
//! ## 执行契约
//!
//! - **输入**：hook 进程经 **stdin** 接收 JSON payload（`hook_event_name` + 基础会话字段
//!   + 事件专属字段）；`$ARGUMENTS` 占位符替换保留为过渡兼容。
//! - **匹配**：matcher 为空或 `*` → 全匹配；`a|b` 管道（仅字母数字下划线）→ 精确列表；
//!   其余 → 正则。无 match_query 的事件（如 `Stop`）不过滤 matcher。
//! - **输出**：stdout 以 `{` 开头按 JSON schema 解析（`decision` / `continue` /
//!   `hookSpecificOutput` 等），否则为纯文本（仅 transcript 展示）；退出码
//!   `2` → 阻断、`0` → 成功、其他非零 → 非阻塞错误；JSON 优先于退出码。
//! - **门控**：工作区未受信任时跳过全部钩子。
//!
//! 配置位于 `settings.json` 的 `hooks` 字段：
//!
//! ```json
//! {
//!   "hooks": {
//!     "PreToolUse": [
//!       { "matcher": "Write|Edit", "hooks": [{ "type": "command", "command": "guard.sh" }] }
//!     ]
//!   }
//! }
//! ```
//!
//! 另支持 `"type": "http"`（POST JSON，响应体走同一输出协议）与占位的 `"type": "prompt"`。

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub use super::output::{
    AggregatedHookResult, Decision, HookJsonOutput, HookOutput, HookSpecificOutput, Outcome,
    PermissionDecision,
};

use super::output::{apply_semantics, raw_output, Transport};

/// 钩子事件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    UserPromptSubmit,
    SessionStart,
    SessionEnd,
    Stop,
    SubagentStart,
    SubagentStop,
    PreCompact,
    PostCompact,
    Notification,
}

impl HookEvent {
    pub fn as_str(&self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::PostToolUseFailure => "PostToolUseFailure",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::SessionStart => "SessionStart",
            HookEvent::SessionEnd => "SessionEnd",
            HookEvent::Stop => "Stop",
            HookEvent::SubagentStart => "SubagentStart",
            HookEvent::SubagentStop => "SubagentStop",
            HookEvent::PreCompact => "PreCompact",
            HookEvent::PostCompact => "PostCompact",
            HookEvent::Notification => "Notification",
        }
    }
}

impl std::fmt::Display for HookEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 单个钩子的执行形态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum HookCommand {
    Command {
        command: String,
        /// Windows 专属命令（`commandWindows`；缺省回退 `command`）。
        #[serde(default, rename = "commandWindows", alias = "command_windows")]
        command_windows: Option<String>,
        /// 超时秒数（缺省 60s）。
        #[serde(default, rename = "timeout", alias = "timeout_sec")]
        timeout: Option<u64>,
    },
    Http {
        url: String,
        /// 超时秒数（缺省 60s）。
        #[serde(default, rename = "timeout", alias = "timeout_sec")]
        timeout: Option<u64>,
    },
    /// 占位：LLM 评估钩子（未实现，执行时记为非阻塞错误）。
    Prompt {
        prompt: String,
        #[serde(default, rename = "timeout", alias = "timeout_sec")]
        timeout: Option<u64>,
    },
    /// 插件 MCP 工具钩子（wire tag `mcp_tool`）：调用插件自带 MCP server 上的工具。
    ///
    /// ava-hooks 为低层 crate，不直接持有 MCP 连接；执行时由会话层拦截并路由到
    /// `MCPManager`（见 ava-server），此处的默认执行记为非阻塞错误。
    // 显式指定 tag：`rename_all = "lowercase"` 会把 McpTool 生成 `mcptool`，
    // 而配置契约的 tag 为蛇形 `mcp_tool`。
    #[serde(rename = "mcp_tool")]
    McpTool {
        server: String,
        tool: String,
        #[serde(default)]
        input: Value,
        #[serde(default, rename = "timeout", alias = "timeout_sec")]
        timeout: Option<u64>,
    },
}

impl HookCommand {
    fn timeout_secs(&self) -> u64 {
        match self {
            HookCommand::Command { timeout, .. }
            | HookCommand::Http { timeout, .. }
            | HookCommand::Prompt { timeout, .. }
            | HookCommand::McpTool { timeout, .. } => timeout.unwrap_or(60),
        }
    }
}

/// 一组同 matcher 的钩子。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatcher {
    pub matcher: Option<String>,
    pub hooks: Vec<HookCommand>,
}

pub type HooksConfig = HashMap<HookEvent, Vec<HookMatcher>>;

/// 从 JSON 值中提取 `hooks` 字段并解析为 `HooksConfig`。
/// 无 `hooks` 字段或解析失败 → 空配置。供各配置来源（settings / 插件 / frontmatter）复用。
pub fn parse_hooks_from(value: &Value) -> HooksConfig {
    value
        .get("hooks")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// 从 YAML frontmatter 文本中解析 `hooks:` 块（供技能与智能体
/// frontmatter 声明钩子）。
///
/// 供 `SKILL.md` / 智能体 `*.md` 的 YAML frontmatter 复用；无 `hooks` 键或解析失败
/// → 空配置。内部将 YAML 反序列化为 JSON 值后经 [`parse_hooks_from`] 提取。
pub fn parse_frontmatter_hooks(yaml: &str) -> HooksConfig {
    serde_yaml::from_str::<Value>(yaml)
        .map(|v| parse_hooks_from(&v))
        .unwrap_or_default()
}

/// 合并多个来源的 hooks 配置（跨 settings 层级**累加**而非覆盖）。
///
/// - 各来源的事件 matcher 组全部保留，互不覆盖；
/// - 对完全相同（matcher + hooks 全等）的 matcher 组跨来源去重，避免同一 handler 重复执行
///   （同一 handler 在多个 settings 文件中重复定义时仅执行一次）。
pub fn merge_configs(sources: impl IntoIterator<Item = HooksConfig>) -> HooksConfig {
    let mut merged: HooksConfig = HashMap::new();
    for src in sources {
        for (event, matchers) in src {
            let entry = merged.entry(event).or_default();
            for m in matchers {
                if !entry.contains(&m) {
                    entry.push(m);
                }
            }
        }
    }
    merged
}

/// 钩子会话上下文（提供 payload 基础字段与 trust 门控）。
#[derive(Debug, Clone, Default)]
pub struct HookSessionContext {
    pub session_id: String,
    pub transcript_path: String,
    pub cwd: String,
    pub permission_mode: Option<String>,
    pub agent_id: Option<String>,
    pub agent_type: Option<String>,
    /// 工作区是否受信任（未信任 → 跳过全部钩子）。
    pub trusted: bool,
}

impl HookSessionContext {
    /// 基础 payload（事件专属字段在 `HookRunner::run` 中合并，基础字段不覆盖已有键）。
    fn base_payload(&self, event: HookEvent) -> Value {
        let mut v = serde_json::json!({
            "hook_event_name": event.as_str(),
            "session_id": self.session_id,
            "transcript_path": self.transcript_path,
            "cwd": self.cwd,
        });
        if let Some(mode) = &self.permission_mode {
            v["permission_mode"] = Value::String(mode.clone());
        }
        if let Some(id) = &self.agent_id {
            v["agent_id"] = Value::String(id.clone());
        }
        if let Some(kind) = &self.agent_type {
            v["agent_type"] = Value::String(kind.clone());
        }
        v
    }
}

/// matcher 匹配语义。
fn matches_pattern(query: &str, pattern: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    // 仅字母数字/下划线/竖线 → 管道精确列表（或裸词精确匹配）。
    let simple =
        pattern.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '|');
    if simple && pattern.contains('|') {
        return pattern.split('|').any(|p| p.trim() == query);
    }
    // 其余（含裸词）→ 正则子串匹配。
    regex::Regex::new(pattern).is_ok_and(|re| re.is_match(query))
}

/// MCP 工具钩子执行器。
///
/// 由会话层注入，负责将 `mcp_tool` 钩子路由到已连接的 MCP server（如插件 `mcp.json`
/// 声明的 server）。ava-hooks 为低层 crate，不持有 MCP 连接，仅通过本 trait 解耦调用。
pub trait HookMcpExecutor: Send + Sync {
    /// 调用 server 上的工具，返回文本结果（按 command 钩子输出语义解释）。
    fn call(
        &self,
        server: &str,
        tool: &str,
        input: Value,
        timeout_secs: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>;
}

/// 钩子执行器。
pub struct HookRunner {
    config: HooksConfig,
    workspace: String,
    session_ctx: HookSessionContext,
    /// 可选 MCP 工具执行器（`mcp_tool` 钩子经此路由；`None` 时记为非阻塞错误）。
    mcp_executor: Option<std::sync::Arc<dyn HookMcpExecutor>>,
}

impl std::fmt::Debug for HookRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookRunner")
            .field("config", &self.config)
            .field("workspace", &self.workspace)
            .field("session_ctx", &self.session_ctx)
            .field("mcp_executor", &self.mcp_executor.is_some())
            .finish()
    }
}

impl Clone for HookRunner {
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            workspace: self.workspace.clone(),
            session_ctx: self.session_ctx.clone(),
            mcp_executor: self.mcp_executor.clone(),
        }
    }
}

impl HookRunner {
    pub fn new(config: HooksConfig, workspace: impl AsRef<Path>) -> Self {
        Self {
            config,
            workspace: workspace.as_ref().to_string_lossy().into_owned(),
            session_ctx: HookSessionContext { trusted: true, ..HookSessionContext::default() },
            mcp_executor: None,
        }
    }

    /// 从 `settings.json` 加载（无该文件 / 无 hooks 字段 → 空配置）。
    pub fn load_from_settings(settings_path: &Path, workspace: impl AsRef<Path>) -> Self {
        let config = std::fs::read_to_string(settings_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .map(|v| parse_hooks_from(&v))
            .unwrap_or_default();
        Self::new(config, workspace)
    }

    /// 从多个 `settings.json` 文件加载并合并（跨来源累加、去重）。
    ///
    /// `paths` 顺序即优先级来源顺序（如 `[用户级, 项目级, 工作区]`），各来源的
    /// `hooks` 字段经 [`merge_configs`] 合并；缺失/无 hooks 字段的来源自动跳过。
    pub fn load_merged_from_files(
        paths: &[&Path],
        workspace: impl AsRef<Path>,
    ) -> Self {
        let sources = paths.iter().filter_map(|p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .map(|v| parse_hooks_from(&v))
        });
        Self::new(merge_configs(sources), workspace)
    }

    /// 注入会话上下文（session_id / cwd / transcript_path / trust 等，P2 由引擎装配）。
    pub fn with_session_ctx(mut self, ctx: HookSessionContext) -> Self {
        self.session_ctx = ctx;
        self
    }

    /// 注入 MCP 工具执行器，使 `mcp_tool` 钩子可路由到已连接的 MCP server。
    pub fn with_mcp_executor(mut self, executor: Arc<dyn HookMcpExecutor>) -> Self {
        self.mcp_executor = Some(executor);
        self
    }

    pub fn session_ctx(&self) -> &HookSessionContext {
        &self.session_ctx
    }

    pub fn is_empty(&self) -> bool {
        self.config.is_empty()
    }

    pub fn config_snapshot(&self) -> &HooksConfig {
        &self.config
    }

    /// 查询某事件命中的钩子（matcher 语义见模块文档；无 match_query 时不过滤）。
    pub fn commands_for(&self, event: HookEvent, match_query: Option<&str>) -> Vec<&HookCommand> {
        let Some(matchers) = self.config.get(&event) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for m in matchers {
            let matched = match (&m.matcher, match_query) {
                (None, _) => true,
                (Some(pattern), Some(query)) => matches_pattern(query, pattern),
                // 无 match_query 的事件不过滤 matcher。
                (Some(_), None) => true,
            };
            if matched {
                out.extend(m.hooks.iter());
            }
        }
        out
    }

    /// 执行某事件命中的全部钩子并聚合结果。
    ///
    /// `event_payload` 携带事件专属字段（如 `tool_name`/`prompt`/`source`/`reason`）；
    /// 基础会话字段与 `hook_event_name` 由本方法合并注入（不覆盖事件专属键）。
    pub async fn run(
        &self,
        event: HookEvent,
        match_query: Option<&str>,
        event_payload: Value,
    ) -> AggregatedHookResult {
        let mut aggregated = AggregatedHookResult::default();
        // trust 门控：未信任工作区跳过全部钩子。
        if !self.session_ctx.trusted {
            return aggregated;
        }
        let base = self.session_ctx.base_payload(event);
        for cmd in self.commands_for(event, match_query) {
            let mut payload = event_payload.clone();
            if let (Some(obj), Some(base_obj)) =
                (payload.as_object_mut(), base.as_object())
            {
                for (k, v) in base_obj {
                    obj.entry(k.clone()).or_insert(v.clone());
                }
            }
            let out = self.run_one(cmd, &payload, event).await;
            aggregated.push(out);
        }
        aggregated
    }

    async fn run_one(&self, cmd: &HookCommand, payload: &Value, event: HookEvent) -> HookOutput {
        let input = payload.to_string();
        match cmd {
            HookCommand::Command { command, command_windows, .. } => {
                let timeout = cmd.timeout_secs();
                // Windows 平台优先用 `commandWindows` 专属命令，否则回退通用命令。
                let command = if cfg!(windows) {
                    command_windows.as_deref().unwrap_or(command)
                } else {
                    command
                };
                let command = command.to_string();
                // `$ARGUMENTS` 占位符替换保留为过渡兼容。
                let expanded = command.replace("$ARGUMENTS", &input);
                let (shell, args) = shell_for(&expanded);
                let spawned = Command::new(shell)
                    .args(&args)
                    .current_dir(&self.workspace)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn();
                let mut child = match spawned {
                    Ok(child) => child,
                    Err(e) => {
                        return apply_semantics(
                            raw_output(
                                command.clone(),
                                String::new(),
                                format!("failed to spawn: {e}"),
                                None,
                                false,
                            ),
                            event,
                            Transport::Process,
                        );
                    }
                };
                let mut stdin = child.stdin.take();
                let mut stdout = child.stdout.take();
                let mut stderr = child.stderr.take();
                let stdin_data = input.clone();
                let writer = tokio::spawn(async move {
                    if let Some(s) = stdin.as_mut() {
                        let _ = s.write_all(stdin_data.as_bytes()).await;
                        let _ = s.flush().await;
                    }
                });
                let raced = tokio::time::timeout(Duration::from_secs(timeout), async {
                    let read_out = async {
                        let mut buf = Vec::new();
                        if let Some(s) = stdout.as_mut() {
                            let _ = s.read_to_end(&mut buf).await;
                        }
                        buf
                    };
                    let read_err = async {
                        let mut buf = Vec::new();
                        if let Some(s) = stderr.as_mut() {
                            let _ = s.read_to_end(&mut buf).await;
                        }
                        buf
                    };
                    let (out, err) = tokio::join!(read_out, read_err);
                    let status = child.wait().await;
                    (out, err, status)
                })
                .await;
                let _ = writer.await;
                match raced {
                    Ok((out, err, Ok(status))) => apply_semantics(
                        raw_output(
                            command.clone(),
                            String::from_utf8_lossy(&out).into_owned(),
                            String::from_utf8_lossy(&err).into_owned(),
                            status.code(),
                            status.success(),
                        ),
                        event,
                        Transport::Process,
                    ),
                    Ok((_, _, Err(e))) => apply_semantics(
                        raw_output(
                            command.clone(),
                            String::new(),
                            format!("wait failed: {e}"),
                            None,
                            false,
                        ),
                        event,
                        Transport::Process,
                    ),
                    Err(_) => {
                        let _ = child.kill().await;
                        apply_semantics(
                            raw_output(
                                command.clone(),
                                String::new(),
                                "timeout".to_string(),
                                None,
                                false,
                            ),
                            event,
                            Transport::Process,
                        )
                    }
                }
            }
            HookCommand::Http { url, .. } => {
                let timeout = cmd.timeout_secs();
                let client = reqwest::Client::new();
                let resp = client
                    .post(url)
                    .timeout(Duration::from_secs(timeout))
                    .json(payload)
                    .send()
                    .await;
                match resp {
                    Ok(resp) => {
                        let status = resp.status().as_u16() as i32;
                        let body = resp.text().await.unwrap_or_default();
                        apply_semantics(
                            raw_output(format!("http {url}"), body, String::new(), Some(status), (200..300).contains(&status)),
                            event,
                            Transport::Http,
                        )
                    }
                    Err(e) => apply_semantics(
                        raw_output(
                            format!("http {url}"),
                            String::new(),
                            format!("request failed: {e}"),
                            None,
                            false,
                        ),
                        event,
                        Transport::Http,
                    ),
                }
            }
            HookCommand::Prompt { .. } => apply_semantics(
                raw_output(
                    "prompt".to_string(),
                    String::new(),
                    "prompt hook: LLM evaluation not implemented".to_string(),
                    None,
                    false,
                ),
                event,
                Transport::Process,
            ),
            HookCommand::McpTool { server, tool, input, .. } => {
                let Some(executor) = &self.mcp_executor else {
                    return apply_semantics(
                        raw_output(
                            format!("mcp_tool {server}:{tool}"),
                            String::new(),
                            "mcp_tool hook: no MCP executor injected (routed by session layer)".to_string(),
                            None,
                            false,
                        ),
                        event,
                        Transport::Process,
                    );
                };
                let timeout = cmd.timeout_secs();
                match executor.call(server, tool, input.clone(), timeout).await {
                    Ok(out) => apply_semantics(
                        raw_output(
                            format!("mcp_tool {server}:{tool}"),
                            out,
                            String::new(),
                            Some(0),
                            true,
                        ),
                        event,
                        Transport::Process,
                    ),
                    Err(e) => apply_semantics(
                        raw_output(
                            format!("mcp_tool {server}:{tool}"),
                            String::new(),
                            e,
                            None,
                            false,
                        ),
                        event,
                        Transport::Process,
                    ),
                }
            }
        }
    }
}

/// 跨平台 shell 选择（Windows → powershell -Command，其余 → sh -c）。
fn shell_for(command: &str) -> (&'static str, Vec<String>) {
    if cfg!(windows) {
        ("powershell", vec!["-NoProfile".into(), "-Command".into(), command.into()])
    } else {
        ("sh", vec!["-c".into(), command.into()])
    }
}

/// 工具事件 payload 辅助（事件专属字段）。
pub fn hook_input(tool_name: &str, tool_input: &Value) -> Value {
    serde_json::json!({
        "tool_name": tool_name,
        "tool_input": tool_input,
    })
}

/// PostToolUse payload（事件专属字段含工具响应）。
pub fn post_tool_use_input(tool_name: &str, tool_input: &Value, tool_response: &Value) -> Value {
    serde_json::json!({
        "tool_name": tool_name,
        "tool_input": tool_input,
        "tool_response": tool_response,
    })
}

/// PostToolUseFailure payload（事件专属字段含错误文案）。
pub fn post_tool_use_failure_input(tool_name: &str, tool_input: &Value, error: &str) -> Value {
    serde_json::json!({
        "tool_name": tool_name,
        "tool_input": tool_input,
        "error": error,
    })
}

/// SessionEnd reason 枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEndReason {
    /// /clear 清空会话。
    Clear,
    /// 会话恢复/切换。
    Resume,
    /// 登出。
    Logout,
    /// 进程退出 / 输入框关闭。
    PromptInputExit,
    /// 其他（如会话删除）。
    Other,
}

impl SessionEndReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Resume => "resume",
            Self::Logout => "logout",
            Self::PromptInputExit => "prompt_input_exit",
            Self::Other => "other",
        }
    }
}

/// SessionEnd payload（reason ∈ clear|resume|logout|prompt_input_exit|other，match_query = reason）。
pub fn session_end_input(reason: SessionEndReason) -> Value {
    serde_json::json!({ "reason": reason.as_str() })
}

/// PreCompact payload（trigger=manual|auto；custom_instructions 可选）。
pub fn pre_compact_input(trigger: &str, custom_instructions: Option<&str>) -> Value {
    let mut v = serde_json::json!({ "trigger": trigger });
    if let Some(ci) = custom_instructions {
        v["custom_instructions"] = Value::String(ci.to_string());
    }
    v
}

/// PostCompact payload（`compact_summary` 为压缩摘要文本；micro 级裁剪为空串）。
pub fn post_compact_input(trigger: &str, compact_summary: &str) -> Value {
    serde_json::json!({ "trigger": trigger, "compact_summary": compact_summary })
}

/// SubagentStart payload（agent 三元组；base 字段由 `HookRunner::run` 合并且不覆盖已有键）。
pub fn subagent_start_input(agent_id: &str, agent_type: &str, agent_transcript_path: Option<&str>) -> Value {
    let mut v = serde_json::json!({ "agent_id": agent_id, "agent_type": agent_type });
    if let Some(path) = agent_transcript_path {
        v["agent_transcript_path"] = Value::String(path.to_string());
    }
    v
}

/// SubagentStop payload（`stop_hook_active` 防递归，同主循环 Stop 语义）。
pub fn subagent_stop_input(
    agent_id: &str,
    agent_type: &str,
    agent_transcript_path: Option<&str>,
    stop_hook_active: bool,
) -> Value {
    let mut v = subagent_start_input(agent_id, agent_type, agent_transcript_path);
    v["stop_hook_active"] = Value::Bool(stop_hook_active);
    v
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
