//! `system_prompt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::sync::Arc;

#[test]
fn priority_override_replaces_everything() {
    let b = SystemPromptBuilder::new()
        .with_default("default")
        .with_custom("custom")
        .with_agent("agent")
        .with_override("override")
        .with_append("append");
    assert_eq!(b.build().unwrap(), "override");
}

#[test]
fn priority_agent_over_custom_over_default() {
    let b = SystemPromptBuilder::new().with_default("default").with_custom("custom");
    assert_eq!(b.build().unwrap(), "custom");
    let b = SystemPromptBuilder::new().with_default("default").with_agent("agent");
    assert_eq!(b.build().unwrap(), "agent");
    let b = SystemPromptBuilder::new().with_default("default");
    assert_eq!(b.build().unwrap(), "default");
}

#[test]
fn clear_agent_falls_back_to_custom_then_default() {
    // agent > custom：清除后回退 custom（切回主智能体语义）。
    let b = SystemPromptBuilder::new().with_default("default").with_custom("custom");
    b.set_agent("agent");
    assert_eq!(b.build().unwrap(), "agent");
    b.clear_agent();
    assert_eq!(b.agent_prompt(), None);
    assert_eq!(b.build().unwrap(), "custom");
    // 无 custom：继续回退 default。
    let b = SystemPromptBuilder::new().with_default("default");
    b.set_agent("agent");
    b.clear_agent();
    assert_eq!(b.build().unwrap(), "default");
}

#[test]
fn append_and_sections_always_added() {
    let b = SystemPromptBuilder::new()
        .with_default("default")
        .with_append("append")
        .with_section(SystemPromptSection::cached("s1", || Some("section1".to_string())));
    let out = b.build().unwrap();
    assert!(out.contains("default"));
    assert!(out.contains("append"));
    assert!(out.contains("section1"));
}

#[test]
fn section_is_cached_until_cleared() {
    let calls = Arc::new(Mutex::new(0usize));
    let calls2 = Arc::clone(&calls);
    let b = SystemPromptBuilder::new().with_default("d").with_section(
        SystemPromptSection::cached("c", move || {
            *calls2.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
            Some("v".to_string())
        }),
    );
    b.build();
    b.build();
    assert_eq!(*calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner), 1, "cached section computed once");
    b.clear_section_cache();
    b.build();
    assert_eq!(*calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner), 2, "recomputed after cache clear");
}

#[test]
fn uncached_section_recomputes_every_turn() {
    let calls = Arc::new(Mutex::new(0usize));
    let calls2 = Arc::clone(&calls);
    let b = SystemPromptBuilder::new().with_default("d").with_section(
        SystemPromptSection::uncached("u", move || {
            *calls2.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
            Some("v".to_string())
        }),
    );
    b.build();
    b.build();
    assert_eq!(*calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner), 2, "uncached section recomputed each build");
}

#[test]
fn default_system_prompt_has_static_sections() {
    let p = default_system_prompt();
    // 身份定位：桌面端知识/办公助手（软件开发只是能力之一），非纯编程工具。
    assert!(p.contains("You are Ava, a desktop agent"));
    assert!(p.contains("office work"));
    assert!(p.contains("# System"));
    assert!(p.contains("# Doing tasks"));
    // 思考与执行纪律：短思考 + 快动手，防 thinking 烧光输出预算截断。
    assert!(p.contains("# Thinking and acting"));
    assert!(p.contains("Think briefly, then act"));
    assert!(p.contains("# Communication style"));
    // 工具发现指引已移入动态 `using_tools_section`（模式感知），静态段不再包含。
    assert!(!p.contains("discover them via ToolSearch"));
}

#[test]
fn default_prompt_keeps_going_and_protects_user_work() {
    let p = default_system_prompt();
    // P1：持续推进到底。
    assert!(p.contains("Keep going until the task is fully resolved"));
    // P1：保护用户在制品。
    assert!(p.contains("may be the user's in-progress work"));
}

#[test]
fn using_tools_section_lists_dynamic_core_tools() {
    // 空清单：不注入。
    assert!(using_tools_section(&[], true).is_none());

    // 全量清单：核心清单 + 发现指引（deferred_active）+ 全部条件化引导。
    let tools: Vec<String> = [
        "ReadFile", "WriteFile", "EditFile", "ListDir", "Grep", "Glob", "PowerShell",
        "TodoWrite", "Skill", "ToolSearch", "ExecuteDeferredTool", "AskUserQuestion",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    let s = using_tools_section(&tools, true).unwrap();
    assert!(s.starts_with("# Using your tools"));
    assert!(s.contains("These tools (ReadFile, WriteFile"));
    assert!(s.contains("discover them via ToolSearch first"));
    assert!(s.contains("Prefer dedicated tools over PowerShell equivalents"));
    assert!(s.contains("Search before saying unknown"));
    assert!(s.contains("TodoWrite tool. Skip it for straightforward tasks"));
    assert!(s.contains("use AskUserQuestion to ask them"));

    // 全量直出（Off / Auto 未超预算）：不注入发现指引。
    let s = using_tools_section(&tools, false).unwrap();
    assert!(!s.contains("discover them via ToolSearch"));

    // 平台过滤：Unix 注册表只含 Bash → 引导只提 Bash。
    let unix_tools: Vec<String> =
        ["ReadFile", "Grep", "Glob", "Bash"].iter().map(ToString::to_string).collect();
    let s = using_tools_section(&unix_tools, true).unwrap();
    assert!(s.contains("over Bash equivalents"));
    assert!(!s.contains("PowerShell"));
    // 无 TodoWrite / AskUserQuestion → 对应引导不注入。
    assert!(!s.contains("TodoWrite tool so"));
    assert!(!s.contains("AskUserQuestion to ask them"));
    // 无委派工具 → 委派分级纪律不注入。
    assert!(!s.contains("Scale the workforce to the job"));
}

#[test]
fn using_tools_section_gates_delegation_discipline() {
    let with = |names: &[&str]| -> String {
        let tools: Vec<String> = names.iter().map(ToString::to_string).collect();
        using_tools_section(&tools, false).unwrap()
    };
    // SpawnAgent 或 Worker 任一存在即注入「要不要派」的门槛判定。
    for names in [
        &["ReadFile", "SpawnAgent"][..],
        &["ReadFile", "Worker"][..],
        &["ReadFile", "SpawnAgent", "Worker"][..],
    ] {
        let s = with(names);
        assert!(s.contains("Scale the workforce to the job"), "missing for {names:?}");
        assert!(s.contains("Never serialize independent work into a single delegation"));
    }
    // 孤立工具面（无编排工具）不注入。
    assert!(!with(&["ReadFile", "WorkerCreate"]).contains("Scale the workforce to the job"));
}

#[test]
fn environment_section_reports_env() {
    // 非 git 临时目录：不注入 git 快照。
    let dir = std::env::temp_dir().join(format!("ava_env_ws_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let s = environment_section(&dir.to_string_lossy(), "test-model").unwrap();
    assert!(s.contains("# Environment"));
    assert!(s.contains(&dir.to_string_lossy().to_string()));
    assert!(s.contains("Is a git repository: No"));
    assert!(s.contains("test-model"));
    assert!(!s.contains("Git snapshot"));
    // 模板插值后无残留引用（§3.4：未注册变量装配期报错，不静默留空）。
    assert!(!s.contains("{{"));
}

#[test]
fn environment_section_includes_git_snapshot_in_repo() {
    // 用本仓库（cwd 向上为 git 仓库）验证快照注入。
    let repo = std::env::current_dir().unwrap();
    if !is_git_repo(&repo) {
        return; // 非 git 环境跳过（跨平台）。
    }
    let s = environment_section(&repo.to_string_lossy(), "test-model").unwrap();
    assert!(s.contains("Is a git repository: Yes"));
    assert!(s.contains("Git snapshot"));
    assert!(s.contains("Git branch"));
    assert!(s.contains("Recent commits"));
}

#[test]
fn default_is_overridden_by_custom_and_agent() {
    let b = SystemPromptBuilder::new()
        .with_default(default_system_prompt())
        .with_custom("custom prompt");
    assert_eq!(b.build().unwrap(), "custom prompt");

    let b = SystemPromptBuilder::new()
        .with_default(default_system_prompt())
        .with_agent("agent prompt");
    assert_eq!(b.build().unwrap(), "agent prompt");
}

#[test]
fn strip_verbatim_prefix_variants() {
    assert_eq!(strip_verbatim_prefix(r"\\?\C:\ws\demo"), r"C:\ws\demo");
    assert_eq!(strip_verbatim_prefix(r"\\?\UNC\server\share"), r"\\server\share");
    assert_eq!(strip_verbatim_prefix(r"C:\ws\demo"), r"C:\ws\demo");
    assert_eq!(strip_verbatim_prefix("/ws/demo"), "/ws/demo");
}

#[test]
fn environment_vars_strips_verbatim_cwd_prefix() {
    // 回归：装配层传入 canonical_workspace_root() 产物（Windows verbatim）时，
    // 环境分节的 cwd 不得带 `\\?\` 前缀——否则模型会照抄为工具调用路径，
    // 前端工具标签随之显示「浏览目录 \\?\C:\...」。
    let vars = environment_vars(r"\\?\C:\ws\demo", "m1").unwrap();
    assert_eq!(vars.get("cwd"), Some(r"C:\ws\demo"));
    // 非 verbatim 输入原样保留。
    let vars = environment_vars("/ws/demo", "m1").unwrap();
    assert_eq!(vars.get("cwd"), Some("/ws/demo"));
}