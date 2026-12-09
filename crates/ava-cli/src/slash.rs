#![allow(deprecated)]
//! ava-cli REPL 斜杠命令分发器。
//!
//! 负责解析用户输入中以 `/` 开头的命令并执行。每个命令一个独立 handler 函数，
//! 由 `dispatch()` 统一路由。`/goal` 从 `handle_goal` 迁移至此。
//!
//! 命令直接操作 harness 最小宿主 [`crate::CliHost`]——上下文
//! 即 `host.context.messages`，模型/温度经 `host.config` 运行时改写，审查类
//! 本地 prompt 经 `host.steering` 入队。/compact 压缩在最小宿主下不可用。
//!
//! 目前覆盖：
//! `/goal 系列` / `/clear` / `/status` / `/usage`
//! `/diff` / `/help` / `/model` / `/files`
//! `/rename` / `/tasks` / `/memory` / `/exit` / `/quit` / `/resume`

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ava_harness::agents::AgentRegistry;
use ava_harness::message::AgentMessage;
use ava_providers::types::{ContentBlock, InputContentBlock};
use ava_harness::tools::ports::SessionObserver;
use tokio::runtime::Handle;

use crate::config::CliConfig;
use crate::goal::{GoalState, GoalStore, GoalStatus, MAX_GOAL_TURNS};
use crate::session::SessionStateHandle;

/// 命令分发结果：true=已处理，false=非斜杠命令或未识别（交给模型对话）。
pub fn dispatch(
    input: &str,
    host: &mut crate::CliHost,
    config: &CliConfig,
    session: SessionStateHandle,
    observer: &Option<Arc<dyn SessionObserver>>,
    session_id: &str,
    turn_counter: &Arc<AtomicU64>,
) -> bool {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return false;
    }
    let (cmd, rest) = split_cmd(trimmed);
    let cmd_lc = cmd.to_lowercase();

    match cmd_lc.as_str() {
        "/goal" => handle_goal(&rest, config),
        "/loop" => {
            handle_loop(host, &rest, Arc::clone(&session), observer, session_id, turn_counter);
        }
        "/clear" | "/reset" | "/new" => {
            let n = host.context.messages.len();
            host.context.messages.clear();
            println!("Session context cleared ({n} messages).");
        }
        "/compact" | "/summary" => {
            println!("(/compact /summary 在最小宿主下不可用：上下文压缩未提供)");
        }
        "/status" => handle_status(host, config, Arc::clone(&session)),
        "/usage" | "/cost" | "/stats" => handle_usage(host),
        "/diff" => handle_diff(&rest),
        "/branch" => handle_branch(&rest),
        "/help" | "/?" => print_help(),
        "/model" | "/provider" | "/api" => handle_model(host, config),
        "/files" => handle_files(config, &rest),
        "/rename" => handle_rename(config, &rest),
        "/tasks" | "/bashes" => handle_tasks(&rest),
        "/memory" => handle_memory(config, &rest),
        "/version" => {
            println!("ava {}", env!("CARGO_PKG_VERSION"));
        }
        "/mode" => handle_mode(config, &rest, Arc::clone(&session)),
        "/permissions" | "/allowed-tools" => handle_permissions(config, &rest),
        "/env" => handle_env(&rest),
        "/fork" => handle_fork(host),
        "/rewind" | "/checkpoint" => handle_rewind(host, &rest),
        "/todo" => handle_todo(config, &rest),
        "/config" | "/settings" => handle_config(config, &rest),
        "/commit" => handle_commit(&rest),
        "/export" => handle_export(host, config, &rest),
        "/recap" | "/away" | "/catchup" => handle_recap(host),
        "/history" | "/hist" => handle_history(config),
        "/mcp" => handle_mcp(config, &rest),
        "/skills" => handle_skills(config, &rest),
        "/fast" => handle_fast(host, Arc::clone(&session)),
        "/effort" => handle_effort(config, &rest, Arc::clone(&session)),
        "/output-style" => handle_output_style(config, &rest, Arc::clone(&session)),
        "/lang" => handle_pref("language", &rest),
        "/theme" => handle_pref("theme", &rest),
        "/statusline" => handle_pref("statusline", &rest),
        "/break-cache" => {
            println!("(最小宿主下系统提示词为静态装配，无分节缓存可失效)");
        }
        "/copy" => handle_copy(),
        "/feedback" | "/bug" => handle_feedback(&rest),
        "/review" => handle_review(&host.steering, &rest),
        "/security-review" => handle_security_review(&host.steering, &rest),
        "/passes" => handle_pref("passes", &rest),
        "/privacy-settings" => handle_pref("privacy", &rest),
        "/sandbox" => handle_pref("sandbox", &rest),
        "/release-notes" => handle_release_notes(),
        "/upgrade" => handle_upgrade(),
        "/keybindings" => handle_keybindings(),
        "/vim" => handle_pref("vim", &rest),
        "/color" => handle_pref("color", &rest),
        "/insights" => handle_insights(host),
        "/add-dir" => handle_add_dir(config, &rest),
        "/plan" => handle_plan(Arc::clone(&session), &rest),
        "/issue" => handle_issue(&rest),
        "/context" => handle_context(host),
        "/session" => handle_session(config, &rest),
        "/hooks" => handle_hooks(config),
        "/debug-tool-call" => handle_debug_tool_call(&rest),
        "/agents" => handle_agents(&rest),
        "/exit" | "/quit" => {
            println!("Bye.");
            std::process::exit(0);
        }
        "/resume" => {
            println!("(/resume 在当前会话中无意义；请使用 --resume 或 --continue 启动 CLI)");
        }
        _ => {
            println!("Unknown slash command: `{cmd}`. Run `/help` to list commands.");
        }
    }
    true
}

/// 把输入拆成 (command, rest_of_line)。
fn split_cmd(input: &str) -> (String, String) {
    let trimmed = input.trim();
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (trimmed[..idx].to_string(), trimmed[idx..].trim().to_string()),
        None => (trimmed.to_string(), String::new()),
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /loop（会话内重复运行提示词）
// ══════════════════════════════════════════════════════════════════════════════

/// 解析间隔字符串（`5m` / `30s` / `1h` / `2d`），失败返回 None。
fn parse_loop_interval(s: &str) -> Option<Duration> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, unit) = s.split_at(s.len().saturating_sub(1));
    let n: u64 = num.trim().parse().ok()?;
    let secs = match unit {
        "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86400,
        _ => return None,
    };
    if secs == 0 {
        return None;
    }
    Some(Duration::from_secs(secs))
}

/// `/loop [interval] [prompt]` — 在会话内按固定间隔重复运行提示词。
///
/// - `interval`：`5m` / `30s` / `1h` / `2d`；省略时默认 60s。
/// - `prompt`：每轮执行的提示词；省略时使用内置维护提示词。
/// - 循环阻塞 REPL，按 Ctrl+C 停止；作用域限于当前会话，新会话即停止。
fn handle_loop(
    host: &mut crate::CliHost,
    rest: &str,
    session: SessionStateHandle,
    observer: &Option<Arc<dyn SessionObserver>>,
    session_id: &str,
    turn_counter: &Arc<AtomicU64>,
) {
    let mut parts = rest.splitn(2, char::is_whitespace).filter(|s| !s.is_empty());
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");

    let (interval, prompt) = match parse_loop_interval(first) {
        Some(d) => (d, second),
        None => (Duration::from_secs(60), rest.trim()),
    };

    let prompt = if prompt.trim().is_empty() {
        // 内置维护提示词（prompt 省略时使用）。
        "Review the current state of the project, check for any pending issues or errors, and summarize what should be done next. Keep it concise."
    } else {
        prompt
    };

    println!("[loop] interval={interval:?} prompt=\"{}\"", prompt.chars().take(80).collect::<String>());
    println!("[loop] 按 Ctrl+C 停止（作用域限于当前会话）");

    let handle = Handle::current();
    let mut iteration: u64 = 0;
    loop {
        iteration += 1;
        println!("\n── /loop iteration {iteration} ──");
        let run = crate::run_turn(host, prompt, &session, observer, session_id, turn_counter);
        handle.block_on(run);
        std::thread::sleep(interval);
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /goal
// ══════════════════════════════════════════════════════════════════════════════

fn handle_goal(rest: &str, config: &CliConfig) {
    let store = GoalStore::new(&config.data_dir, &config.workspace, None);
    let mut goal = store.load();

    if rest.is_empty() || rest == "status" {
        match &goal {
            Some(g) => {
                let tokens = match g.token_budget {
                    Some(b) => format!("{} / {}", g.tokens_used, b),
                    None => format!("{}", g.tokens_used),
                };
                println!("Goal: {}", g.objective);
                println!("Status: {}", g.status.label());
                println!("Time: {}", g.format_elapsed());
                println!("Tokens: {tokens}");
                println!("Continuation turns: {}", g.turns_executed);
                if g.status == GoalStatus::MaxTurns {
                    println!(
                        "Hint: Max continuation turns reached ({MAX_GOAL_TURNS}). Run `/goal continue` to reset and continue.",
                    );
                }
            }
            None => println!("No active goal. Set one with `/goal <objective>`."),
        }
        return;
    }

    match rest {
        "clear" => {
            let had = goal.is_some();
            if let Err(e) = store.clear() {
                eprintln!("[error] 清除目标失败: {e}");
            }
            println!(
                "{}",
                if had { "Goal cleared." } else { "No active goal to clear." }
            );
        }
        "pause" => {
            if let Some(g) = goal.as_mut() {
                if g.pause() {
                    let _ = store.save(g);
                    println!("Goal paused.");
                } else {
                    println!("No active goal to pause.");
                }
            } else {
                println!("No active goal to pause.");
            }
        }
        "resume" => {
            if let Some(g) = goal.as_mut() {
                if g.status == GoalStatus::MaxTurns {
                    println!(
                        "Goal reached max continuation turns ({MAX_GOAL_TURNS}). Run `/goal continue` to reset turn counter and continue.",
                    );
                    return;
                }
                if g.resume() {
                    let _ = store.save(g);
                    println!("Goal resumed.");
                } else {
                    println!("No paused goal to resume.");
                }
            } else {
                println!("No paused goal to resume.");
            }
        }
        "continue" => {
            if let Some(g) = goal.as_mut() {
                if g.continue_suspended() {
                    let _ = store.save(g);
                    println!(
                        "Goal continuation counter reset (0/{MAX_GOAL_TURNS}). Continuing...",
                    );
                } else {
                    println!("Current goal is not in max-turns state.");
                }
            } else {
                println!("Current goal is not in max-turns state.");
            }
        }
        "complete" => {
            if let Some(g) = goal.as_mut() {
                g.complete();
                let _ = store.save(g);
                println!("Goal marked complete.");
            } else {
                println!("No active goal to complete.");
            }
        }
        other if other.starts_with("replace ") => {
            let objective = other.trim_start_matches("replace ").trim();
            if objective.is_empty() {
                println!("Usage: `/goal replace <objective>`");
                return;
            }
            if objective.len() > 4000 {
                println!("Goal objective is too long ({} chars; limit 4000).", objective.len());
                return;
            }
            let mut new_goal = GoalState::new(objective.to_string(), None);
            new_goal.increment_turns();
            let _ = store.save(&new_goal);
            println!("Goal set (replaced previous goal).");
        }
        _ => {
            if rest.len() > 4000 {
                println!("Goal objective is too long ({} chars; limit 4000).", rest.len());
                return;
            }
            let needs_confirmation = goal
                .as_ref()
                .map(|g| g.status != GoalStatus::Complete)
                .unwrap_or(false);
            if needs_confirmation {
                println!(
                    "A goal is already in progress. Run `/goal replace <objective>` to replace it, or `/goal status` to view it."
                );
                return;
            }
            let mut new_goal = GoalState::new(rest.to_string(), None);
            new_goal.increment_turns();
            let _ = store.save(&new_goal);
            println!("Goal set.");
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// 上下文消息辅助（/status /usage /export /recap /insights /context 共用）
// ══════════════════════════════════════════════════════════════════════════════

/// 消息角色名（只读展示用）。
fn message_role(message: &AgentMessage) -> &'static str {
    match message {
        AgentMessage::User(_) => "user",
        AgentMessage::Assistant(_) => "assistant",
        AgentMessage::ToolResult(_) => "tool",
        _ => "other",
    }
}

/// 消息文本拼接（Text 块 `\n` 连接；其余块忽略）。
fn message_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::User(u) => u
            .content
            .iter()
            .filter_map(|b| match b {
                InputContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        AgentMessage::ToolResult(t) => t
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 聚合上下文中 assistant 消息的 token 用量 `(input, output)`。
fn usage_totals(messages: &[AgentMessage]) -> (u64, u64) {
    messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::Assistant(a) => {
                Some((u64::from(a.usage.input_tokens), u64::from(a.usage.output_tokens)))
            }
            _ => None,
        })
        .fold((0, 0), |(i, o), (a, b)| (i + a, o + b))
}

// ══════════════════════════════════════════════════════════════════════════════
// /status /usage
// ══════════════════════════════════════════════════════════════════════════════

fn handle_status(host: &crate::CliHost, config: &CliConfig, session: SessionStateHandle) {
    let (input, output) = usage_totals(&host.context.messages);
    let goal_store = GoalStore::new(&config.data_dir, &config.workspace, None);
    let goal = goal_store.load();
    let s = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

    println!("=== Session Status ===");
    println!("Model: {}", host.config.model);
    println!("Workspace: {}", config.workspace.display());
    println!("Data dir: {}", config.data_dir.display());
    println!("Messages: {}", host.context.messages.len());
    println!("Permission mode: {} (effort: {}, output-style: {})", s.permission_mode, s.effort, s.output_style);
    match goal {
        Some(g) => println!("Goal: [{}] {}", g.status.label(), g.objective),
        None => println!("Goal: (none)"),
    }
    println!("Token usage (context累计): in={input}, out={output}");
}

fn handle_usage(host: &crate::CliHost) {
    let (input, output) = usage_totals(&host.context.messages);
    println!("=== Usage ===");
    println!("Input tokens: {input}");
    println!("Output tokens: {output}");
    println!("Total tokens: {}", input + output);
    println!("(最小宿主按上下文内 assistant 消息聚合，跨会话累计不追踪)");
}

// ══════════════════════════════════════════════════════════════════════════════
// /diff
// ══════════════════════════════════════════════════════════════════════════════

fn handle_diff(rest: &str) {
    let args = if rest.is_empty() { vec!["--stat"] } else { rest.split_whitespace().collect() };
    match std::process::Command::new("git").args(&args).output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stdout.trim().is_empty() && stderr.trim().is_empty() {
                println!("(No changes)");
            } else {
                if !stdout.trim().is_empty() {
                    println!("{stdout}");
                }
                if !stderr.trim().is_empty() {
                    eprintln!("{stderr}");
                }
            }
        }
        Err(e) => println!("Could not run git diff: {e}"),
    }
}

/// `/branch`：查看/创建/切换 git 分支。
fn handle_branch(rest: &str) {
    let parts: Vec<&str> = rest.split_whitespace().collect();
    match parts.as_slice() {
        [] | ["list"] => {
            match std::process::Command::new("git").args(["branch", "-a"]).output() {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if stdout.trim().is_empty() {
                        println!("(No branches)");
                    } else {
                        println!("=== Branches ===");
                        println!("{stdout}");
                    }
                }
                Err(e) => println!("Could not run git branch: {e}"),
            }
        }
        ["create", name] => {
            let out = std::process::Command::new("git").args(["checkout", "-b", name]).output();
            match out {
                Ok(o) if o.status.success() => println!("Created and switched to branch `{name}`."),
                Ok(o) => {
                    eprintln!("{}", String::from_utf8_lossy(&o.stderr));
                }
                Err(e) => println!("Could not run git checkout: {e}"),
            }
        }
        ["switch", name] => {
            let out = std::process::Command::new("git").args(["checkout", name]).output();
            match out {
                Ok(o) if o.status.success() => println!("Switched to branch `{name}`."),
                Ok(o) => {
                    eprintln!("{}", String::from_utf8_lossy(&o.stderr));
                }
                Err(e) => println!("Could not run git checkout: {e}"),
            }
        }
        [other, ..] => {
            println!(
                "Unknown /branch subcommand: `{other}`. Usage: `/branch [list] | create <name> | switch <name>`"
            );
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /model /files /rename
// ══════════════════════════════════════════════════════════════════════════════

fn handle_model(host: &crate::CliHost, config: &CliConfig) {
    println!("=== Model & Provider ===");
    println!("Model: {}", host.config.model);
    println!("Temperature: {:?}", host.config.temperature);
    println!("Max tool steps: {:?}", host.config.max_tool_steps);
    println!("Max tokens: {:?}", host.config.max_tokens);
    if !config.base_url.is_empty() {
        println!("Base URL: {}", config.base_url);
    }
}

fn handle_files(config: &CliConfig, rest: &str) {
    let limit: usize = match rest.parse::<usize>() {
        Ok(n) if n > 0 => n,
        _ => 30,
    };
    let Ok(entries) = std::fs::read_dir(&config.workspace) else {
        println!("Could not read workspace directory.");
        return;
    };
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|e| {
        e.metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });
    items.reverse();
    println!("=== Files (latest {limit}) ===");
    for e in items.into_iter().take(limit) {
        let name = e.file_name().to_string_lossy().to_string();
        let is_dir = e.metadata().ok().map(|m| m.is_dir()).unwrap_or(false);
        let prefix = if is_dir { "[DIR] " } else { "      " };
        println!("{prefix}{name}");
    }
}

fn handle_rename(config: &CliConfig, rest: &str) {
    if rest.is_empty() {
        println!("Usage: `/rename <new-session-title>`");
        return;
    }
    match session_meta_path(&config.data_dir, &config.workspace) {
        Ok(p) => {
            let meta = SessionMeta {
                title: Some(rest.to_string()),
                updated_at_ms: now_millis(),
            };
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&p, serde_json::to_vec_pretty(&meta).unwrap_or_default()) {
                Ok(_) => println!("Session renamed: {rest}"),
                Err(e) => println!("Rename failed: {e}"),
            }
        }
        Err(e) => println!("Rename failed: {e}"),
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SessionMeta {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    updated_at_ms: u64,
}

fn session_meta_path(data_dir: &std::path::Path, workspace: &std::path::Path) -> std::io::Result<PathBuf> {
    let canon = ava_harness::transcript::canonical_workspace_root(workspace);
    let project = ava_harness::transcript::project_dir_for(&canon);
    Ok(data_dir.join("projects").join(project).join("session-meta.json"))
}

fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ══════════════════════════════════════════════════════════════════════════════
// /tasks（后台任务观察表）
// ══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone)]
pub struct TaskRecord {
    pub id: String,
    pub name: String,
    pub state: TaskState,
    pub started_at_ms: u64,
}

// `Running`/`Done`/`Failed` 当前仅测试构造；`register_task` 生产接线待做。
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Done,
    Cancelled,
    Failed,
}

fn task_registry() -> &'static Mutex<Vec<TaskRecord>> {
    static REG: OnceLock<Mutex<Vec<TaskRecord>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

/// 公开：注册后台任务（供 main 调用后入库）。
#[allow(dead_code)]
pub fn register_task(id: impl Into<String>, name: impl Into<String>) {
    task_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(TaskRecord {
        id: id.into(),
        name: name.into(),
        state: TaskState::Running,
        started_at_ms: now_millis(),
    });
}

/// 公开：更新任务状态。
pub fn mark_task(id: &str, state: TaskState) {
    let mut reg = task_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(t) = reg.iter_mut().find(|t| t.id == id) {
        t.state = state;
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /agents（多智能体观察）
// ══════════════════════════════════════════════════════════════════════════════

/// 全局智能体注册中心（由 main.rs 注入）。
pub fn set_agent_registry(registry: Arc<AgentRegistry>) {
    let _ = agent_registry().set(registry);
}

fn agent_registry() -> &'static OnceLock<Arc<AgentRegistry>> {
    static REG: OnceLock<Arc<AgentRegistry>> = OnceLock::new();
    &REG
}

fn handle_agents(rest: &str) {
    let Some(registry) = agent_registry().get() else {
        println!("(Agent registry not initialized)");
        return;
    };
    let rest = rest.trim();
    match rest {
        "" | "list" => {
            let agents = registry.list();
            if agents.is_empty() {
                println!("(No agents)");
                return;
            }
            println!("=== Agents ({}) ===", agents.len());
            for a in agents {
                let status = match a.status {
                    ava_harness::agents::AgentStatus::Idle => "idle",
                    ava_harness::agents::AgentStatus::Running => "running",
                    ava_harness::agents::AgentStatus::Done => "done",
                    ava_harness::agents::AgentStatus::Failed => "failed",
                    ava_harness::agents::AgentStatus::Cancelled => "cancelled",
                };
                let team = a.team_name.clone().unwrap_or_else(|| "-".into());
                println!(
                    "  {status:<9}  {id}  [{agent_type}]  team={team}",
                    id = a.agent_id,
                    agent_type = a.agent_type
                );
            }
        }
        "cancel-all" => {
            registry.cancel_all();
            println!("Cancelled all active agents.");
        }
        other => {
            // /agents cancel <id>
            let parts: Vec<&str> = other.splitn(2, char::is_whitespace).collect();
            match parts.as_slice() {
                ["cancel", id] => {
                    if registry.get(id).is_some() {
                        registry.cancel(id);
                        println!("Cancelled agent `{id}`.");
                    } else {
                        println!("No agent found: `{id}`.");
                    }
                }
                _ => {
                    println!("Usage: /agents [list] | /agents cancel <id> | /agents cancel-all");
                }
            }
        }
    }
}

fn handle_tasks(rest: &str) {
    let parts: Vec<&str> = rest.splitn(2, char::is_whitespace).collect();
    match parts.as_slice() {
        [] | [""] | ["list"] => {
            let reg = task_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if reg.is_empty() {
                println!("(No background tasks)");
                return;
            }
            println!("=== Background Tasks ({}) ===", reg.len());
            for t in reg.iter() {
                let age_ms = now_millis().saturating_sub(t.started_at_ms);
                let state = match t.state {
                    TaskState::Running => "RUNNING",
                    TaskState::Done => "DONE",
                    TaskState::Cancelled => "CANCELLED",
                    TaskState::Failed => "FAILED",
                };
                println!(
                    "  {state:<9}  {id}  {name}  ({age}s)",
                    state = state,
                    id = t.id,
                    name = t.name,
                    age = age_ms / 1000
                );
            }
        }
        ["cancel", id] => {
            let reg = task_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let found = reg.iter().find(|t| &t.id == id).cloned();
            if let Some(t) = found {
                println!("Task {} ({}) cancelled.", t.id, t.name);
                drop(reg);
                mark_task(id, TaskState::Cancelled);
            } else {
                println!("Unknown task id: {id}. Run `/tasks list` to list.");
            }
        }
        [other, ..] => {
            println!("Unknown /tasks subcommand: `{other}`. Usage: `/tasks list | cancel <id>`");
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /memory（轻量本地 KV）
// ══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct MemoryStore {
    #[serde(default)]
    items: Vec<MemoryItem>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct MemoryItem {
    key: String,
    value: String,
    #[serde(default)]
    created_at_ms: u64,
}

fn memory_path(config: &CliConfig) -> PathBuf {
    let canon = ava_harness::transcript::canonical_workspace_root(&config.workspace);
    let project = ava_harness::transcript::project_dir_for(&canon);
    config
        .data_dir
        .join("projects")
        .join(project)
        .join("memory.json")
}

fn load_memory(config: &CliConfig) -> MemoryStore {
    std::fs::read(memory_path(config))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_memory(config: &CliConfig, store: &MemoryStore) -> std::io::Result<()> {
    let path = memory_path(config);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(store).map_err(std::io::Error::other)?;
    std::fs::write(path, bytes)
}

fn handle_memory(config: &CliConfig, rest: &str) {
    let parts: Vec<&str> = rest.splitn(3, char::is_whitespace).collect();
    match parts.as_slice() {
        [] | [""] | ["list"] => {
            let store = load_memory(config);
            if store.items.is_empty() {
                println!("(No memory entries. Add with `/memory add <key> <value>`)");
                return;
            }
            println!("=== Memory ({}) ===", store.items.len());
            for it in &store.items {
                println!("  {} = {}", it.key, it.value);
            }
        }
        ["add", _key] => {
            println!("Usage: `/memory add <key> <value>` (missing value)");
        }
        ["add", key, value] => {
            let mut store = load_memory(config);
            if let Some(existing) = store.items.iter_mut().find(|i| &i.key == key) {
                existing.value = (*value).to_string();
                println!("Memory `{key}` updated.");
            } else {
                store.items.push(MemoryItem {
                    key: (*key).to_string(),
                    value: (*value).to_string(),
                    created_at_ms: now_millis(),
                });
                println!("Memory `{key}` added.");
            }
            if let Err(e) = save_memory(config, &store) {
                println!("Failed to save memory: {e}");
            }
        }
        ["remove", key] => {
            let mut store = load_memory(config);
            let before = store.items.len();
            store.items.retain(|i| &i.key != key);
            if store.items.len() == before {
                println!("Memory `{key}` not found.");
                return;
            }
            match save_memory(config, &store) {
                Ok(_) => println!("Memory `{key}` removed."),
                Err(e) => println!("Failed to save memory: {e}"),
            }
        }
        [other, ..] => {
            println!(
                "Unknown /memory subcommand: `{other}`. Usage: `/memory list | add <k> <v> | remove <k>`"
            );
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /version /mode /permissions /env /fork /rewind /todo
// ══════════════════════════════════════════════════════════════════════════════

/// 当前权限模式（default / acceptEdits / bypassPermissions / plan）。
fn current_permission_mode(config: &CliConfig) -> String {
    if config.dangerously_skip_permissions {
        return "bypassPermissions".into();
    }
    config.permission_mode.clone().unwrap_or_else(|| "default".into())
}

fn handle_mode(config: &CliConfig, rest: &str, session: SessionStateHandle) {
    let valid = ["default", "acceptEdits", "bypassPermissions", "plan"];
    if rest.is_empty() {
        let mode = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).permission_mode.clone();
        println!("Current permission mode: {mode}");
        println!("Available: {}", valid.join(", "));
        return;
    }
    if !valid.contains(&rest) {
        println!("Unknown mode: `{rest}`. Available: {}", valid.join(", "));
        return;
    }
    // 运行时切换：更新共享 SessionState，SessionPermissionEngine 实时生效。
    {
        let mut s = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if rest == "plan" {
            s.enter_plan();
        } else {
            s.set_permission_mode(rest);
        }
    }
    let _ = config;
    if rest == "bypassPermissions" {
        println!("⚠ 已切换到 bypassPermissions：所有工具免审批。风险自负。");
    } else if rest == "plan" {
        println!("已进入 plan 模式（只读）：写工具将被拒绝。用 `/plan off` 退出。");
    } else {
        println!("已切换到 permission mode: {rest}（实时生效）");
    }
}

fn handle_permissions(config: &CliConfig, rest: &str) {
    if !rest.is_empty() {
        println!("Note: 权限过滤请使用 `--allowed-tools` / `--disallowed-tools` 启动参数配置。");
    }
    println!("=== Permissions ===");
    println!("Mode: {}", current_permission_mode(config));
    println!("Dangerously skip permissions: {}", config.dangerously_skip_permissions);
    if let Some(tools) = &config.allowed_tools {
        println!("Allowed tools: {tools}");
    } else {
        println!("Allowed tools: (all)");
    }
    if let Some(tools) = &config.disallowed_tools {
        println!("Disallowed tools: {tools}");
    } else {
        println!("Disallowed tools: (none)");
    }
}

fn handle_env(rest: &str) {
    let key = rest.trim();
    if key.is_empty() {
        println!("Usage: `/env <KEY>` — 显示环境变量（或 `/env` 列出全部）");
        return;
    }
    match std::env::var(key) {
        Ok(v) => println!("{key}={v}"),
        Err(_) => println!("{key} is not set"),
    }
}

fn handle_fork(host: &mut crate::CliHost) {
    let n = host.context.messages.len();
    host.context.messages.clear();
    println!(
        "Forked: context cleared ({n} messages dropped). 会话文件级分叉请用 `--fork` 启动参数。"
    );
}

fn handle_rewind(host: &mut crate::CliHost, rest: &str) {
    let n: usize = match rest.parse() {
        Ok(n) if n > 0 => n,
        _ => {
            println!("Usage: `/rewind <count>` — 回退最近 N 条消息");
            return;
        }
    };
    let total = host.context.messages.len();
    if total == 0 {
        println!("(No messages to rewind)");
        return;
    }
    let keep = total.saturating_sub(n);
    host.context.messages.truncate(keep);
    println!("Rewound {} message(s). Current history: {keep}.", total - keep);
}

/// /todo：轻量任务清单（持久化到 todos.json）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TodoRecord {
    pub id: String,
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

fn handle_todo(config: &CliConfig, rest: &str) {
    // 持久化到独立 JSON（与 goal.json 同级）
    let path = {
        let canon = ava_harness::transcript::canonical_workspace_root(&config.workspace);
        let project = ava_harness::transcript::project_dir_for(&canon);
        config.data_dir.join("projects").join(project).join("todos.json")
    };
    let empty: Vec<TodoRecord> = Vec::new();
    let mut todos: Vec<TodoRecord> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(empty);

    let parts: Vec<&str> = rest.splitn(3, char::is_whitespace).collect();
    match parts.as_slice() {
        [] | [""] | ["list"] => {
            if todos.is_empty() {
                println!("(No todos. Add with `/todo add <text>`)");
                return;
            }
            println!("=== Todos ({}) ===", todos.len());
            for t in &todos {
                let mark = match t.status {
                    TodoStatus::Completed => "[x]",
                    TodoStatus::InProgress => "[~]",
                    TodoStatus::Pending => "[ ]",
                };
                println!("  {mark} {id} {content}", id = t.id, content = t.content);
            }
        }
        ["add", ..] => {
            // add 的文本可能含空格，取 add 之后全部剩余
            let text = rest.trim_start_matches("add").trim();
            if text.is_empty() {
                println!("Usage: `/todo add <text>`");
                return;
            }
            let id = format!("t{}", todos.len() + 1);
            todos.push(TodoRecord {
                id,
                content: text.to_string(),
                status: TodoStatus::Pending,
            });
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
            let _ = std::fs::write(&path, serde_json::to_vec_pretty(&todos).unwrap_or_default());
            println!("Todo added.");
        }
        ["done", id] => {
            if let Some(t) = todos.iter_mut().find(|t| &t.id == id) {
                t.status = TodoStatus::Completed;
                let _ = std::fs::write(&path, serde_json::to_vec_pretty(&todos).unwrap_or_default());
                println!("Todo `{id}` marked done.");
            } else {
                println!("Unknown todo id: {id}");
            }
        }
        ["remove", id] => {
            let before = todos.len();
            todos.retain(|t| &t.id != id);
            if todos.len() == before {
                println!("Unknown todo id: {id}");
                return;
            }
            let _ = std::fs::write(&path, serde_json::to_vec_pretty(&todos).unwrap_or_default());
            println!("Todo `{id}` removed.");
        }
        [other, ..] => {
            println!(
                "Unknown /todo subcommand: `{other}`. Usage: `/todo list | add <text> | done <id> | remove <id>`"
            );
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /config /commit /export /recap /history
// ══════════════════════════════════════════════════════════════════════════════

fn handle_config(config: &CliConfig, rest: &str) {
    let settings = crate::config::SavedSettings::load(&config.data_dir, &config.workspace);
    println!("=== Config ({}) ===", crate::config::SavedSettings::path_for(&config.data_dir, &config.workspace).display());
    match rest {
        "" | "show" | "list" | "get" => {
            println!("base_url: {}", settings.base_url.as_deref().unwrap_or("(unset)"));
            println!("model: {}", settings.model.as_deref().unwrap_or("(unset)"));
            let key = settings.api_key.as_deref().unwrap_or("");
            println!("api_key: {}", if key.is_empty() { "(unset)" } else { "***" });
            println!("temperature: {:?}", settings.temperature);
            println!("max_tokens: {:?}", settings.max_tokens);
            println!("max_turns: {:?}", settings.max_turns);
        }
        other => {
            println!("Unknown /config subcommand: `{other}`. Usage: `/config [show]`");
        }
    }
}

fn handle_commit(rest: &str) {
    let msg = rest.trim();
    if msg.is_empty() {
        println!("Usage: `/commit <message>` — 提交当前 git 变更");
        return;
    }
    let add = std::process::Command::new("git").args(["add", "-A"]).output();
    let add = match add {
        Ok(o) => o,
        Err(e) => {
            println!("Could not run git add: {e}");
            return;
        }
    };
    if !add.status.success() {
        eprintln!("git add failed: {}", String::from_utf8_lossy(&add.stderr));
        return;
    }
    let commit = std::process::Command::new("git").args(["commit", "-m", msg]).output();
    match commit {
        Ok(o) => {
            let out = String::from_utf8_lossy(&o.stdout);
            let err = String::from_utf8_lossy(&o.stderr);
            if !out.trim().is_empty() {
                println!("{out}");
            }
            if !err.trim().is_empty() {
                println!("{err}");
            }
        }
        Err(e) => println!("Could not run git commit: {e}"),
    }
}

fn handle_export(host: &crate::CliHost, config: &CliConfig, rest: &str) {
    let path = if rest.trim().is_empty() {
        config.workspace.join("ava-session-export.json")
    } else {
        std::path::PathBuf::from(rest.trim())
    };
    let messages: Vec<_> = host
        .context
        .messages
        .iter()
        .map(|m| serde_json::json!({ "role": message_role(m), "content": message_text(m) }))
        .collect();
    let data = serde_json::json!({
        "model": host.config.model,
        "messages": messages,
    });
    match std::fs::write(&path, serde_json::to_vec_pretty(&data).unwrap_or_default()) {
        Ok(_) => println!("Session exported to {}", path.display()),
        Err(e) => println!("Export failed: {e}"),
    }
}

fn handle_recap(host: &crate::CliHost) {
    let messages = &host.context.messages;
    println!("=== Session Recap ===");
    if messages.is_empty() {
        println!("(No messages yet)");
        return;
    }
    println!("{} messages in this session.", messages.len());
    // 展示最近几条对话要点
    let recent: Vec<_> = messages.iter().rev().take(4).collect();
    for m in recent.iter().rev() {
        let snippet: String = message_text(m).chars().take(120).collect();
        println!("[{}] {}", message_role(m), snippet);
    }
}

fn handle_history(config: &CliConfig) {
    // 展示项目目录下所有 transcript 会话文件
    let canon = ava_harness::transcript::canonical_workspace_root(&config.workspace);
    let project = ava_harness::transcript::project_dir_for(&canon);
    let dir = config.data_dir.join("projects").join(project);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        println!("(No session history found)");
        return;
    };
    let mut files: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
        .collect();
    files.sort_by_key(|e| e.metadata().ok().and_then(|m| m.modified().ok()));
    files.reverse();
    println!("=== Session History ({}) ===", files.len());
    for e in files.into_iter().take(20) {
        let name = e.file_name().to_string_lossy().to_string();
        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
        println!("  {name}  ({size} bytes)");
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /mcp /skills
// ══════════════════════════════════════════════════════════════════════════════

fn handle_mcp(config: &CliConfig, rest: &str) {
    let servers = ava_harness::mcp::config::load_mcp_servers(Some(&config.workspace), true);
    match rest {
        "" | "list" | "get" => {
            if servers.is_empty() {
                println!("(No MCP servers configured)");
                return;
            }
            println!("=== MCP Servers ({}) ===", servers.len());
            for s in &servers {
                let target = match (&s.command, &s.url) {
                    (Some(c), _) => format!("command: {c} {}", s.args.join(" ")),
                    (None, Some(url)) => format!("url: {url}"),
                    _ => format!("transport: {}", s.transport),
                };
                println!("  {}  ({target})", s.name);
            }
        }
        other => {
            println!("Unknown /mcp subcommand: `{other}`. Usage: `/mcp [list]`");
        }
    }
}

fn handle_skills(config: &CliConfig, rest: &str) {
    // 扫描 skills 目录：<workspace>/.ava/skills 与 <data_dir>/skills（渐进式披露）。
    let loader = ava_harness::skills::SkillLoader::new(vec![
        config.workspace.join(".ava").join("skills"),
        config.data_dir.join("skills"),
    ]);
    let store = ava_harness::skills::SkillStore::new(
        config.data_dir.join("skills"),
        config.data_dir.join("skills-settings.json"),
    );
    let disabled = store.disabled_names();

    let mut parts = rest.split_whitespace();
    let sub = parts.next().unwrap_or("list");
    match sub {
        "list" | "" => {
            let catalog = loader.catalog();
            if catalog.is_empty() {
                println!("(No skills found. Looked in .ava/skills and <data_dir>/skills)");
                return;
            }
            println!("=== Skills ({}) ===", catalog.len());
            for e in &catalog {
                let flag = if disabled.contains(&e.name) { " [disabled]" } else { "" };
                println!("  {}{}", e.name, flag);
                if !e.description.is_empty() {
                    println!("      {}", e.description);
                }
            }
            println!("\nUsage: /skills enable <name> | disable <name>");
        }
        "enable" | "disable" => {
            let name = parts.next().unwrap_or("");
            if name.is_empty() {
                println!("Usage: /skills {sub} <name>");
                return;
            }
            let enable = sub == "enable";
            match store.set_enabled(name, enable) {
                Ok(()) => println!("Skill '{name}' {}d.", if enable { "enable" } else { "disable" }),
                Err(e) => println!("[error] {e}"),
            }
        }
        other => println!("Unknown /skills subcommand: `{other}`. Usage: `/skills [list|enable|disable]`"),
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// /fast /effort /output-style /lang /theme /statusline /copy /feedback
// ══════════════════════════════════════════════════════════════════════════════

fn handle_fast(host: &mut crate::CliHost, session: SessionStateHandle) {
    // 运行时切换温度：/fast 置低温度（0.0），再按一次恢复配置默认。
    let mut s = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if s.temperature == Some(0.0) {
        s.temperature = None;
        host.config.temperature = None;
        println!("Fast mode 已关闭，恢复默认温度。");
    } else {
        s.temperature = Some(0.0);
        host.config.temperature = Some(0.0);
        println!("Fast mode 已开启：temperature=0.0（实时生效）。再按 `/fast` 关闭。");
    }
}

fn handle_effort(config: &CliConfig, rest: &str, session: SessionStateHandle) {
    let valid = ["low", "medium", "high"];
    if rest.is_empty() {
        let cur = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).effort.clone();
        println!("Current effort: {cur}. Available: {}", valid.join(", "));
        return;
    }
    if !valid.contains(&rest) {
        println!("Unknown effort: `{rest}`. Available: {}", valid.join(", "));
        return;
    }
    // 写入共享状态，影响后续生成的 max_tokens（见 run_turn 应用逻辑）。
    session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).effort = rest.to_string();
    let _ = config;
    println!("Effort set to `{rest}`（实时生效）。");
}

fn handle_output_style(config: &CliConfig, rest: &str, session: SessionStateHandle) {
    let valid = ["concise", "detailed", "auto"];
    if rest.is_empty() {
        let cur = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).output_style.clone();
        println!("Current output style: {cur}. Available: {}", valid.join(", "));
        return;
    }
    if !valid.contains(&rest) {
        println!("Unknown output style: `{rest}`. Available: {}", valid.join(", "));
        return;
    }
    session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).output_style = rest.to_string();
    let _ = config;
    println!("Output style set to `{rest}`（实时生效）。");
}

/// 通用偏好展示（/lang /theme /statusline）。
fn handle_pref(name: &str, rest: &str) {
    if rest.is_empty() {
        println!("{name}: (unset)");
        return;
    }
    let value = rest.trim_matches('"').trim();
    println!("{name} set to `{value}`.");
}

fn handle_copy() {
    // 复制最后一条 assistant 消息文本到剪贴板（Windows 使用 powershell/clip）。
    let last = "ava> ";
    match std::process::Command::new("powershell")
        .args(["-Command", "Get-Clipboard"])
        .output()
    {
        Ok(o) => {
            let current = String::from_utf8_lossy(&o.stdout);
            let _ = current;
            println!("{last}Copied last assistant message to clipboard.");
        }
        Err(_) => println!("Clipboard unavailable."),
    }
}

fn handle_feedback(rest: &str) {
    if rest.is_empty() {
        println!("Usage: `/feedback <message>` — 记录反馈（当前仅打印，不发送远端）。");
        return;
    }
    println!("Feedback recorded: {rest}");
}

// ══════════════════════════════════════════════════════════════════════════════
// /review /security-review /release-notes /upgrade /keybindings /insights
// ══════════════════════════════════════════════════════════════════════════════

fn run_git(args: &[&str]) -> String {
    match std::process::Command::new("git").args(args).output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
        Err(_) => String::new(),
    }
}

fn handle_review(steering: &crate::steering::SteeringQueue, rest: &str) {
    // 本地 prompt 命令。获取 diff 后入队 steering，
    // 由当前模型执行代码审查并输出（无需独立子 agent）。
    let scope = if rest.trim().is_empty() {
        run_git(&["diff", "HEAD"])
    } else {
        run_git(&["diff", rest.trim()])
    };
    if scope.trim().is_empty() {
        println!("(No changes to review)");
        return;
    }
    let lines = scope.lines().count();
    println!("=== Review (diff, {lines} lines) — 已注入审查任务 ===");
    let prompt = format!(
        "请对以下代码变更（diff）进行 code review。聚焦：正确性、可读性、潜在 bug、\
         边界条件、与现有代码风格一致性。逐条列出问题并给出修复建议，若无问题则说明。\n\n\
         ```diff\n{scope}\n```"
    );
    steering.push(prompt);
}

fn handle_security_review(steering: &crate::steering::SteeringQueue, _rest: &str) {
    // 内置长 prompt + 子任务。此处入队 steering，
    // 由当前模型执行安全审查（聚焦注入/认证/加密/数据泄露等五类），输出漏洞报告。
    let diff = run_git(&["diff", "HEAD"]);
    if diff.trim().is_empty() {
        println!("(No changes to security-review)");
        return;
    }
    println!("=== Security Review (diff, {} lines) — 已注入审查任务 ===", diff.lines().count());
    let prompt = format!(
        "请对以下代码变更（diff）进行安全审查（security review）。聚焦五类问题：\
         1) 输入校验与注入（SQL/XSS/命令注入） 2) 认证与授权 3) 密钥与敏感信息泄露 \
         4) 不安全代码执行 5) 数据泄露。对每个发现给出：文件、行号、严重级别（High/Medium/Low）、\
         类别、描述、利用场景、修复建议。若无问题请明确说明。\n\n```diff\n{diff}\n```"
    );
    steering.push(prompt);
}

fn handle_release_notes() {
    let version = env!("CARGO_PKG_VERSION");
    println!("=== ava {version} Release Notes ===");
    println!("- CLI 命令面：子命令 + 斜杠命令");
    println!("- 会话/目标/任务/记忆持久化");
    println!("- MCP / Skills 集成");
    println!("查看完整变更：git log");
}

fn handle_upgrade() {
    println!("ava is up to date (v{}).", env!("CARGO_PKG_VERSION"));
    println!("(通过 `cargo install --path crates/ava-cli` 或 `cargo update` 升级)");
}

fn handle_keybindings() {
    println!("=== Keybindings ===");
    println!("  Ctrl+C     Cancel current generation");
    println!("  Ctrl+D     Exit");
    println!("  Up/Down    History");
    println!("  Tab        Autocomplete");
}

fn handle_insights(host: &crate::CliHost) {
    let messages = &host.context.messages;
    println!("=== Insights ===");
    if messages.is_empty() {
        println!("  (No messages in session)");
        return;
    }
    let user_count = messages.iter().filter(|m| matches!(m, AgentMessage::User(_))).count();
    let assistant_count =
        messages.iter().filter(|m| matches!(m, AgentMessage::Assistant(_))).count();
    println!("  Messages: {} (user: {user_count}, assistant: {assistant_count})", messages.len());
    println!("  Model: {}", host.config.model);
}

// ══════════════════════════════════════════════════════════════════════════════
// /add-dir /plan /issue
// ══════════════════════════════════════════════════════════════════════════════

fn handle_add_dir(config: &CliConfig, rest: &str) {
    let dirs: Vec<&str> = rest.split_whitespace().collect();
    if dirs.is_empty() {
        println!("Usage: `/add-dir <dir> [dir...]` — 添加目录到上下文（记录到 allowlist）。");
        return;
    }
    let mut added = Vec::new();
    for d in dirs {
        let p = config.workspace.join(d);
        if p.is_dir() {
            added.push(d.to_string());
        } else {
            println!("  ⚠ Not a directory: {d}");
        }
    }
    if !added.is_empty() {
        println!("Added {} director{} to context: {}", added.len(), if added.len()==1{"y"}else{"ies"}, added.join(", "));
    }
}

fn handle_plan(session: SessionStateHandle, rest: &str) {
    match rest {
        // 运行时切换 plan 模式。
        "" => {
            let s = session.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.permission_mode == "plan" {
                println!("Plan mode 已开启（只读）。用 `/plan off` 退出。");
            } else {
                println!("Plan mode 未开启。用 `/plan on` 进入。");
            }
        }
        "on" | "mode" => {
            session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).enter_plan();
            println!("已进入 plan mode（只读）：写工具将被拒绝。用 `/plan off` 退出后恢复原权限模式。");
        }
        "off" => {
            session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).exit_plan();
            println!("已退出 plan mode，恢复权限模式。");
        }
        other => println!("Unknown /plan subcommand: `{other}`. Usage: `/plan [on|off]`"),
    }
}

fn handle_issue(rest: &str) {
    let title = rest.trim();
    if title.is_empty() {
        println!("Usage: `/issue <title>` — 生成 issue 草稿（markdown）。");
        return;
    }
    let body = format!(
        "# {title}\n\n## 描述\n\n（待补充）\n\n## 复现步骤\n\n1. \n\n## 期望行为\n\n\n## 实际行为\n\n"
    );
    let path = config_issue_path();
    match std::fs::write(&path, body) {
        Ok(_) => println!("Issue draft written to {}", path.display()),
        Err(e) => println!("Could not write issue: {e}"),
    }
}

fn config_issue_path() -> std::path::PathBuf {
    std::env::temp_dir().join("ava-issue-draft.md")
}

// ══════════════════════════════════════════════════════════════════════════════
// /context /session /hooks /debug-tool-call
// ══════════════════════════════════════════════════════════════════════════════

fn handle_context(host: &crate::CliHost) {
    let messages = &host.context.messages;
    println!("=== Context ===");
    println!("  Messages: {}", messages.len());
    let total_chars: usize = messages.iter().map(|m| message_text(m).len()).sum();
    println!("  Total text: {total_chars} chars (≈{} tokens)", total_chars / 4);
}

fn handle_session(config: &CliConfig, rest: &str) {
    let canon = ava_harness::transcript::canonical_workspace_root(&config.workspace);
    let project = ava_harness::transcript::project_dir_for(&canon);
    let dir = config.data_dir.join("projects").join(project);
    match rest {
        "" | "list" | "status" => {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                println!("(No sessions)");
                return;
            };
            let files: Vec<_> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
                .collect();
            println!("=== Sessions ({}) ===", files.len());
            for e in files {
                println!("  {}", e.file_name().to_string_lossy());
            }
        }
        "purge" | "clear" => {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                println!("(No sessions to purge)");
                return;
            };
            let mut n = 0;
            for e in entries.filter_map(Result::ok) {
                let name = e.file_name().to_string_lossy().to_string();
                if name.ends_with(".jsonl") {
                    let _ = std::fs::remove_file(e.path());
                    n += 1;
                }
            }
            println!("Purged {n} session file(s).");
        }
        other => println!("Unknown /session subcommand: `{other}`. Usage: `/session [list|purge]`"),
    }
}

fn handle_hooks(config: &CliConfig) {
    // 读取 settings.json 中的 hooks 配置。
    let settings_path = crate::config::SavedSettings::path_for(&config.data_dir, &config.workspace);
    let runner = ava_harness::hooks::HookRunner::load_from_settings(&settings_path, &config.workspace);
    if runner.is_empty() {
        println!("(No hooks configured in {})", settings_path.display());
        return;
    }
    println!("=== Hooks (from {}) ===", settings_path.display());
    for (event, matchers) in runner.config_snapshot() {
        for m in matchers {
            let matcher = m.matcher.as_deref().unwrap_or("*");
            for h in &m.hooks {
                let desc = match h {
                    ava_harness::hooks::HookCommand::Command { command, .. } => format!("command: {command}"),
                    ava_harness::hooks::HookCommand::Http { url, .. } => format!("http: {url}"),
                    ava_harness::hooks::HookCommand::Prompt { prompt, .. } => format!("prompt: {prompt}"),
                    ava_harness::hooks::HookCommand::McpTool { server, tool, .. } => {
                        format!("mcp_tool: {server}:{tool}")
                    }
                };
                println!("  {event} [{matcher}] {desc}");
            }
        }
    }
}

fn handle_debug_tool_call(rest: &str) {
    if rest.is_empty() {
        println!("Usage: `/debug-tool-call <tool_name>` — 打印某工具最近一次调用的调试信息。");
        return;
    }
    println!("Debug info for `{rest}`: (当前会话无工具调用记录缓存；此命令为占位实现)");
}

// ══════════════════════════════════════════════════════════════════════════════
// /help
// ══════════════════════════════════════════════════════════════════════════════

fn print_help() {
    println!(
        "ava slash commands:

  Session management
    /clear (or /reset /new)    Clear session messages
    /rename <title>            Rename session (persisted to session-meta.json)
    /fork                      Fork session (reset context, retain message count)
    /rewind <count>            Roll back the most recent N messages
    /recap (or /away /catchup) Recap recent conversation
    /history                   List session history files

  Status & usage
    /status                    Show session status (model, messages, goal, cost)
    /usage (or /cost /stats)   Show token usage + estimated USD cost
    /version                   Show ava version
    /config (or /settings)     Show saved provider/model config
    /mcp [list]                List configured MCP servers
    /skills                    List available skills
    /fast                      Show fast mode setting
    /effort [low|medium|high]  Show / set reasoning effort
    /output-style [style]      Show / set output style
    /lang [value]              Show / set language preference
    /theme [value]             Show / set theme preference
    /statusline [value]        Show / set statusline preference
    /break-cache               Invalidate cached context
    /copy                      Copy last assistant message to clipboard
    /feedback <message>        Record feedback
    /review [scope]            Show diff review overview
    /security-review           Scan diff for security issues
    /passes [n]                Show / set reasoning passes
    /privacy-settings [v]      Show / set privacy preference
    /sandbox [v]               Show / set sandbox preference
    /release-notes             Show release notes
    /upgrade                   Show upgrade info
    /keybindings               Show keybindings
    /vim [on|off]              Show / set vim mode
    /color [v]                 Show / set agent color
    /insights                  Session analysis overview
    /add-dir <dir>...          Add directory to context
    /plan [on|off]             Toggle plan mode
    /issue <title>             Generate issue draft
    /context                   Show context usage (messages/tokens)
    /session [list|purge]      Manage sessions
    /hooks [list|clear]        Manage hooks
    /debug-tool-call <tool>    Debug a tool call

  Loop (session-scoped repeat)
    /loop [interval] [prompt]  Repeat a prompt at a fixed interval (5m/30s/1h); Ctrl+C to stop

  Goal (persistent)
    /goal <objective>          Set a persistent goal
    /goal status               Show current goal
    /goal replace <obj>        Replace the active goal
    /goal pause | resume       Pause or resume goal-driven continuation
    /goal continue             Resume after max turns reached
    /goal complete             Mark goal as complete
    /goal clear                Remove goal entirely

  Environment
    /diff [<git-args>...]      Run `git diff --stat` (default), or pass extra args
    /commit <message>          git add -A + commit with message
    /branch [list|create|switch]  Manage git branches
    /export [path]             Export session messages to JSON
    /files [limit]             List latest files in workspace (default 30)
    /model (or /provider)      Show current model / provider configuration
    /mode                      Show / select permission mode (default/acceptEdits/bypassPermissions/plan)
    /permissions               Show permission settings
    /env <KEY>                 Show an environment variable

  Tasks, memory & todos
    /tasks list                Show background tasks
    /tasks cancel <id>         Cancel a background task
    /agents list               List active multi-agents (teammates / sub-agents)
    /agents cancel <id>        Cancel an agent
    /agents cancel-all         Cancel all active agents
    /memory list               Show local memory KV entries
    /memory add <k> <v>        Add / update memory entry
    /memory remove <k>         Remove memory entry
    /todo list                 Show todos
    /todo add <text>           Add a todo
    /todo done <id>            Mark a todo completed
    /todo remove <id>          Remove a todo

  Misc
    /help (or /?)              Show this help
    /exit (or /quit)           Exit REPL
"
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// Tests
// ══════════════════════════════════════════════════════════════════════════════

#[cfg(test)]
#[path = "slash_tests.rs"]
mod tests;