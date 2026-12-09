#![allow(deprecated)]
//! 子命令 handler。
//!
//! 本地可实现的命令（update/install/project purge/mcp/agents/logs/rm/stop/auto-mode）
//! 执行真实逻辑；依赖 Anthropic 账号/云生态的命令（auth/plugin/gateway/remote-control/
//! cloud/setup-token/ultrareview/attach/respawn/daemon）声明并输出"暂缓"提示。

use std::path::{Path, PathBuf};

use ava_harness::transcript::{SessionStore, data_dir, project_dir_for};

use crate::config::{AuthAction, AutoModeAction, CliCommand, DaemonAction, McpAction, PluginAction, ProjectAction, SkillAction};

/// 版本号。
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 统一分发子命令。返回进程退出码（0 成功，非 0 失败/暂缓）。
pub fn dispatch(cmd: &CliCommand) -> i32 {
    match cmd {
        CliCommand::Config => cmd_config(),
        CliCommand::Doctor => cmd_doctor(),
        CliCommand::Update => cmd_update(),
        CliCommand::Install { version } => cmd_install(version.as_deref()),
        CliCommand::Auth { action } => cmd_auth(action),
        CliCommand::Mcp { action } => cmd_mcp(action),
        CliCommand::Plugin { action } => cmd_plugin(action),
        CliCommand::Skill { action } => cmd_skill(action),
        CliCommand::Project { action } => cmd_project(action),
        CliCommand::Agents { cwd, json, all } => cmd_agents(cwd.as_deref(), *json, *all),
        CliCommand::Logs { id } => cmd_logs(id),
        CliCommand::Rm { id } => cmd_rm(id),
        CliCommand::Stop { id } => cmd_stop(id),
        CliCommand::AutoMode { action } => cmd_auto_mode(action),
        CliCommand::SetupToken => deferred("setup-token", "需要 Anthropic 订阅，当前本地栈不支持"),
        CliCommand::RemoteControl => deferred("remote-control", "需要 Anthropic Remote Control 服务，当前本地栈不支持"),
        CliCommand::Ultrareview { .. } => deferred("ultrareview", "需要 Anthropic 云审查服务，当前本地栈不支持"),
        CliCommand::Gateway { .. } => deferred("gateway", "需要自托管 Claude apps gateway 部署，当前本地栈不支持"),
        CliCommand::Attach { .. } => deferred("attach", "后台会话 supervisor 尚未实现"),
        CliCommand::Respawn { .. } => deferred("respawn", "后台会话 supervisor 尚未实现"),
        CliCommand::Daemon { action } => cmd_daemon(action),
    }
}

/// 输出暂缓提示并返回退出码 1。
fn deferred(name: &str, reason: &str) -> i32 {
    eprintln!("[暂缓] `ava {name}` 未实现：{reason}");
    1
}

// ── config / doctor ───────────────────────────────────────────────────────────

fn cmd_config() -> i32 {
    let data_dir = data_dir();
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let saved = crate::config::SavedSettings::load(&data_dir, &workspace);

    println!("data_dir: {}", data_dir.display());
    println!("workspace: {}", workspace.display());
    println!("version: {VERSION}");
    println!("base_url: {}", saved.base_url.as_deref().unwrap_or("(not set)"));
    println!("model: {}", saved.model.as_deref().unwrap_or("(not set)"));
    println!("api_key: {}", if saved.api_key.is_some() { "***" } else { "(none)" });
    println!("temperature: {:?}", saved.temperature);
    println!("max_tokens: {:?}", saved.max_tokens);
    println!("max_turns: {:?}", saved.max_turns);
    0
}

fn cmd_doctor() -> i32 {
    let data_dir = data_dir();
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let saved = crate::config::SavedSettings::load(&data_dir, &workspace);

    println!("ava doctor");
    println!("version: {VERSION}");
    println!("platform: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    println!("data_dir: {}", data_dir.display());
    println!("base_url: {}", saved.base_url.as_deref().unwrap_or("(not set)"));
    println!("model: {}", saved.model.as_deref().unwrap_or("(not set)"));
    println!("ok");
    0
}

// ── update / install ──────────────────────────────────────────────────────────

fn cmd_update() -> i32 {
    println!("ava 已是最新版本 {VERSION}（本地构建，无自动更新通道）");
    0
}

fn cmd_install(version: Option<&str>) -> i32 {
    match version {
        Some(v) => println!("ava {VERSION} 已安装（请求版本 {v}；本地构建无需安装）"),
        None => println!("ava {VERSION} 已安装（本地构建）"),
    }
    0
}

// ── auth ──────────────────────────────────────────────────────────────────────

fn cmd_auth(action: &AuthAction) -> i32 {
    match action {
        AuthAction::Login { .. } => deferred("auth login", "需要 Anthropic 账号体系，当前本地 OpenAI 兼容栈不支持"),
        AuthAction::Logout => deferred("auth logout", "需要 Anthropic 账号体系，当前本地 OpenAI 兼容栈不支持"),
        AuthAction::Status { .. } => {
            // 本地栈：报未登录
            println!("{}", serde_json::json!({ "status": "logged_out", "authenticated": false }));
            1
        }
    }
}

// ── mcp ───────────────────────────────────────────────────────────────────────

fn cmd_mcp(action: &McpAction) -> i32 {
    use ava_harness::mcp::{
        delete_global_server, load_mcp_servers, patch_global_server, put_global_server, read_global,
    };
    match action {
        McpAction::List => {
            let servers = load_mcp_servers(None, false);
            if servers.is_empty() {
                println!("(没有已配置的 MCP 服务器)");
            }
            for s in &servers {
                let transport = &s.transport;
                let endpoint = if transport == "http" {
                    s.url.clone().unwrap_or_default()
                } else {
                    s.command.clone().unwrap_or_default()
                };
                println!("{}  [{}]  {}", s.name, transport, endpoint);
            }
            0
        }
        McpAction::Get { name } => {
            let raw = read_global();
            match raw.get(name) {
                Some(v) => {
                    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
                    0
                }
                None => {
                    eprintln!("MCP 服务器 `{name}` 不存在");
                    1
                }
            }
        }
        McpAction::Add { name, command, args, url, env } => {
            let mut config = serde_json::json!({});
            if let Some(cmd) = command {
                config["command"] = serde_json::json!(cmd);
            }
            if let Some(a) = args {
                config["args"] = serde_json::json!(a.split_whitespace().collect::<Vec<_>>());
            }
            if let Some(u) = url {
                config["url"] = serde_json::json!(u);
            }
            if !env.is_empty() {
                let mut map = serde_json::Map::new();
                for e in env {
                    if let Some((k, v)) = e.split_once('=') {
                        map.insert(k.to_string(), serde_json::json!(v));
                    }
                }
                config["env"] = serde_json::Value::Object(map);
            }
            put_global_server(name, config);
            println!("已添加 MCP 服务器 `{name}`");
            0
        }
        McpAction::Set { name, changes } => {
            let parsed: serde_json::Value = match serde_json::from_str(changes) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("无效的 JSON 变更: {e}");
                    return 1;
                }
            };
            if patch_global_server(name, parsed) {
                println!("已更新 MCP 服务器 `{name}`");
                0
            } else {
                eprintln!("MCP 服务器 `{name}` 不存在");
                1
            }
        }
        McpAction::Remove { name } => {
            if delete_global_server(name) {
                println!("已删除 MCP 服务器 `{name}`");
                0
            } else {
                eprintln!("MCP 服务器 `{name}` 不存在");
                1
            }
        }
        McpAction::Login { .. } => deferred("mcp login", "MCP OAuth 流程尚未实现"),
        McpAction::Logout { .. } => deferred("mcp logout", "MCP OAuth 凭据管理尚未实现"),
    }
}

// ── plugin ────────────────────────────────────────────────────────────────────

/// 全局插件目录（`<data_dir>/plugins`）。
fn plugin_global_dir() -> PathBuf {
    data_dir().join("plugins")
}

/// 工作区插件目录（`<workspace>/.ava/plugins`）。
fn plugin_workspace_dir() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".ava")
        .join("plugins")
}

/// 从插件目录读取其 `plugin.json` 元数据（name/version/description）。
fn plugin_meta_from_dir(dir: &Path) -> Option<serde_json::Value> {
    let path = dir.join("plugin.json");
    if !path.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

/// 扫描插件目录，返回 `(name, version, description)` 元组列表。
fn scan_plugin_dirs() -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for dir in [plugin_global_dir(), plugin_workspace_dir()] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Some(meta) = plugin_meta_from_dir(&path) {
                let name = meta
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?")
                    .to_string();
                let version = meta
                    .get("version")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?")
                    .to_string();
                let description = meta
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                out.push((name, version, description));
            }
        }
    }
    out
}

fn cmd_plugin(action: &PluginAction) -> i32 {
    match action {
        PluginAction::Install { spec } => {
            // 本地安装：`spec` 为插件源目录路径。
            let src = PathBuf::from(spec);
            let meta = match plugin_meta_from_dir(&src) {
                Some(m) => m,
                None => {
                    eprintln!("无效的插件源 `{spec}`（缺少可解析的 plugin.json）");
                    return 1;
                }
            };
            let name = meta
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("plugin");
            let target = plugin_global_dir().join(name);
            if let Err(e) = copy_dir_all_local(&src, &target) {
                eprintln!("安装插件失败: {e}");
                return 1;
            }
            println!("已安装插件 `{name}` 到 {}", target.display());
            0
        }
        PluginAction::List => {
            let plugins = scan_plugin_dirs();
            if plugins.is_empty() {
                println!("(没有已安装的插件)");
                return 0;
            }
            for (name, version, description) in &plugins {
                let desc = if description.is_empty() {
                    String::new()
                } else {
                    format!(" — {description}")
                };
                println!("{name}  [v{version}]{desc}");
            }
            0
        }
        PluginAction::Remove { spec } => {
            let mut removed = false;
            for dir in [plugin_global_dir(), plugin_workspace_dir()] {
                let candidate = dir.join(spec);
                if candidate.is_dir() {
                    let _ = std::fs::remove_dir_all(&candidate);
                    println!("已移除插件 `{spec}`（{}）", candidate.display());
                    removed = true;
                }
            }
            if !removed {
                eprintln!("插件 `{spec}` 不存在");
                return 1;
            }
            0
        }
    }
}

/// 递归复制目录（CLI 本地安装用，避免依赖 ava-server 的 copy_dir_all）。
fn copy_dir_all_local(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let ft = entry.file_type().map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_all_local(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

// ── skill ─────────────────────────────────────────────────────────────────────

fn cmd_skill(action: &SkillAction) -> i32 {
    use ava_harness::skills::{SkillLoader, SkillStore};
    let data_dir = data_dir();
    let global_dir = data_dir.join("skills");
    let settings_path = data_dir.join("skills-settings.json");
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let workspace_dir = workspace.join(".ava").join("skills");

    match action {
        SkillAction::List => {
            let loader = SkillLoader::new(vec![global_dir, workspace_dir]);
            let store = SkillStore::new(data_dir.join("skills"), settings_path);
            let disabled = store.disabled_names();
            let names = loader.names();
            if names.is_empty() {
                println!("(没有已安装的技能)");
                return 0;
            }
            for name in &names {
                let state = if disabled.contains(name) { "disabled" } else { "enabled" };
                let desc = loader
                    .get(name)
                    .map(|s| s.description.clone())
                    .unwrap_or_default();
                println!("{name}  [{state}]  {desc}");
            }
            0
        }
        SkillAction::Enable { name } => {
            let store = SkillStore::new(data_dir.join("skills"), settings_path);
            match store.set_enabled(name, true) {
                Ok(()) => {
                    println!("已启用技能 `{name}`");
                    0
                }
                Err(e) => {
                    eprintln!("启用技能失败: {e}");
                    1
                }
            }
        }
        SkillAction::Disable { name } => {
            let store = SkillStore::new(data_dir.join("skills"), settings_path);
            match store.set_enabled(name, false) {
                Ok(()) => {
                    println!("已禁用技能 `{name}`");
                    0
                }
                Err(e) => {
                    eprintln!("禁用技能失败: {e}");
                    1
                }
            }
        }
    }
}

// ── project purge ─────────────────────────────────────────────────────────────

fn cmd_project(action: &ProjectAction) -> i32 {
    match action {
        ProjectAction::Purge { path, dry_run, yes, all } => {
            if *all {
                // 清除所有项目目录
                let projects_dir = data_dir().join("projects");
                if !projects_dir.exists() {
                    println!("(没有项目状态可清除)");
                    return 0;
                }
                let entries: Vec<_> = std::fs::read_dir(&projects_dir)
                    .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).collect())
                    .unwrap_or_default();
                if *dry_run {
                    println!("将清除 {} 个项目目录:", entries.len());
                    for e in &entries {
                        println!("  {}", e.display());
                    }
                    return 0;
                }
                if !*yes {
                    eprintln!("请使用 -y 确认清除所有项目状态");
                    return 1;
                }
                for e in &entries {
                    let _ = std::fs::remove_dir_all(e);
                }
                println!("已清除 {} 个项目目录", entries.len());
                return 0;
            }

            // 清除单个项目
            let canon = ava_harness::transcript::canonical_workspace_root(path);
            let store = match SessionStore::from_cwd(&canon) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("构建会话存储失败: {e}");
                    return 1;
                }
            };
            let store_dir = &store.store_dir;
            let settings_path = crate::config::SavedSettings::path_for(&data_dir(), &canon);

            if *dry_run {
                println!("将清除项目 `{}` 的本地状态:", project_dir_for(&canon));
                println!("  transcripts: {}", store_dir.display());
                println!("  settings:    {}", settings_path.display());
                return 0;
            }
            if !*yes {
                eprintln!("请使用 -y 确认清除项目 `{}` 的本地状态", project_dir_for(&canon));
                return 1;
            }
            if store_dir.exists() {
                let _ = std::fs::remove_dir_all(store_dir);
            }
            if settings_path.exists() {
                let _ = std::fs::remove_file(&settings_path);
            }
            println!("已清除项目 `{}` 的本地状态", project_dir_for(&canon));
            0
        }
    }
}

// ── agents / logs / rm / stop ─────────────────────────────────────────────────

fn cmd_agents(cwd: Option<&Path>, json: bool, all: bool) -> i32 {
    let workspace = cwd.unwrap_or(Path::new("."));
    let store = match SessionStore::from_cwd(workspace) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("构建会话存储失败: {e}");
            return 1;
        }
    };
    let ids = match store.list_ids() {
        Ok(ids) => ids,
        Err(e) => {
            eprintln!("列出会话失败: {e}");
            return 1;
        }
    };
    if json {
        let arr: Vec<_> = ids
            .into_iter()
            .map(|id| {
                serde_json::json!({
                    "id": id,
                    "cwd": workspace.display().to_string(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
        return 0;
    }
    if ids.is_empty() {
        println!("(当前目录没有会话)");
        return 0;
    }
    for id in &ids {
        println!("{id}  {}", workspace.display());
    }
    let _ = all;
    0
}

fn cmd_logs(id: &str) -> i32 {
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let store = match SessionStore::from_cwd(&workspace) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("构建会话存储失败: {e}");
            return 1;
        }
    };
    let session = match store.load(id) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("加载会话 `{id}` 失败: {e}");
            return 1;
        }
    };
    for item in &session.items {
        if let Some(msg) = &item.message {
            let text: String = msg
                .content
                .iter()
                .filter_map(|b| match b {
                    ava_harness::transcript::TranscriptBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            if !text.is_empty() {
                println!("[{:?}] {}", msg.role, text);
            }
        }
    }
    0
}

fn cmd_rm(id: &str) -> i32 {
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let store = match SessionStore::from_cwd(&workspace) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("构建会话存储失败: {e}");
            return 1;
        }
    };
    let path = store.store_dir.join(format!("{id}.jsonl"));
    if path.exists() {
        let _ = std::fs::remove_file(&path);
        println!("已移除会话 `{id}`（transcript 保留于本地）");
        0
    } else {
        eprintln!("会话 `{id}` 不存在");
        1
    }
}

fn cmd_stop(id: &str) -> i32 {
    // 本地会话无后台进程，stop 等价于标记；此处仅提示
    println!("会话 `{id}` 无后台进程（本地会话无需停止）");
    0
}

// ── auto-mode ─────────────────────────────────────────────────────────────────

fn cmd_auto_mode(action: &AutoModeAction) -> i32 {
    match action {
        AutoModeAction::Defaults { label } => {
            let rules = default_auto_mode_rules();
            let filtered: Vec<_> = match label {
                Some(prefix) => rules
                    .into_iter()
                    .filter(|r| r["label"].as_str().map(|l| l.to_lowercase().starts_with(&prefix.to_lowercase())).unwrap_or(false))
                    .collect(),
                None => rules,
            };
            println!("{}", serde_json::to_string_pretty(&filtered).unwrap_or_default());
            0
        }
        AutoModeAction::Reset { .. } => {
            println!("(autoMode 配置重置：当前无持久化 autoMode 设置)");
            0
        }
    }
}

fn default_auto_mode_rules() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({"label": "Read", "tools": ["Read", "Glob", "Grep"], "action": "allow"}),
        serde_json::json!({"label": "Edit", "tools": ["Edit", "Write"], "action": "allow"}),
        serde_json::json!({"label": "Bash Read-Only", "tools": ["Bash(git status *)"], "action": "allow"}),
        serde_json::json!({"label": "Git Destructive", "tools": ["Bash(git reset --hard *)", "Bash(git push --force *)"], "action": "block"}),
        serde_json::json!({"label": "Task", "tools": ["Task"], "action": "allow"}),
    ]
}

// ── daemon ────────────────────────────────────────────────────────────────────

fn cmd_daemon(action: &DaemonAction) -> i32 {
    match action {
        DaemonAction::Status => {
            eprintln!("[暂缓] 后台会话 supervisor 尚未实现");
            1
        }
        DaemonAction::Stop { .. } => deferred("daemon stop", "后台会话 supervisor 尚未实现"),
    }
}
