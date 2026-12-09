//! 核心名单遗漏检测（对齐按需加载设计 §5-P1.5）。
//!
//! 遍历 `builtin_registry` 实际注册的工具，断言关键工具同时满足：
//! ① 已注册（注册名与名单引用一致）；② 被 `core_tools` 名单判定为核心。
//! 任一名单拼写偏差或遗漏都会让核心工具静默延迟化，在此暴露。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use ava_toolkit::{builtin_registry, Workspace};
use ava_harness::tools::ToolRegistry;

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_core_tools_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn core_list_covers_key_builtin_registry_tools() {
    let registry = builtin_registry(
        Arc::new(Workspace::new(tmpdir("ws"))),
        ava_toolkit::jobs::SessionId::new("test"),
        Vec::new(),
        tmpdir("todo").join("todos.json"),
    );
    // 全量原生面（批次 A 收口）：builtin + native + 元工具直接注册。
    let registered: Vec<String> = registry.schemas().iter().map(|d| d.name.clone()).collect();

    // RunShell 按平台注册为 PowerShell（Windows）/ Bash（Unix）。
    let platform_shell = if cfg!(windows) { "PowerShell" } else { "Bash" };
    for name in [
        // 文件与检索
        "ReadFile",
        "EditFile",
        "WriteFile",
        "ListDir",
        "Glob",
        "Grep",
        // shell（平台名）
        platform_shell,
        // 任务与交互
        "TodoWrite",
        "AskUserQuestion",
        // 计划
        "EnterPlanMode",
        "ProposePlan",
        // 元工具（builtin_registry 自行注入）
        "ToolSearch",
        "ExecuteDeferredTool",
        "ToolSuggest",
    ] {
        assert!(
            registered.iter().any(|n| n == name),
            "builtin_registry 未注册关键工具: {name}"
        );
        assert!(
            ava_toolkit::core_tools::is_core_tool(name),
            "关键工具不在核心名单（将静默延迟化）: {name}"
        );
    }
}

#[test]
fn meta_tools_are_registered_by_builtin_registry() {
    // 元工具必须由 builtin_registry 注入且直出（核心名单一等公民定位）。
    let registry = builtin_registry(
        Arc::new(Workspace::new(tmpdir("meta_ws"))),
        ava_toolkit::jobs::SessionId::new("test"),
        Vec::new(),
        tmpdir("meta_todo").join("todos.json"),
    );
    let names: Vec<String> = registry.schemas().iter().map(|d| d.name.clone()).collect();
    for name in ["ToolSearch", "ExecuteDeferredTool", "ToolSuggest"] {
        assert!(names.iter().any(|n| n == name), "元工具未注册: {name}");
    }
}

#[test]
fn scenario_tools_enabled_only_within_scenario_registry() {
    // 群聊 / 智能体团队工具不在全局名单；仅在显式启用的注册表实例内直出
    // （"场景即名单"：注册即可见，非对应场景不可见）。
    use ava_toolkit::Registry;

    let scenario_tools = ["SendGroupMessage", "TeamTaskCreate", "ConsensusRead"];

    // 全局视角：名单不含场景工具，默认注册表不直出。
    for name in scenario_tools {
        assert!(
            !ava_toolkit::core_tools::is_core_tool(name),
            "场景工具不得进入全局名单: {name}"
        );
    }

    let group_registry = Registry::new(Vec::new()).with_scenario_tools(scenario_tools);
    for name in scenario_tools {
        assert!(
            group_registry.is_direct(name),
            "场景启用后应直出: {name}"
        );
    }
    // 场景启用不影响全局名单判定。
    assert!(group_registry.is_direct("ReadFile"));
    assert!(!group_registry.is_direct("RequestDirectory"));

    // 未启用场景集的注册表（如普通会话）：场景工具不可见。
    let plain_registry = Registry::new(Vec::new());
    for name in scenario_tools {
        assert!(!plain_registry.is_direct(name), "非场景注册表不应直出: {name}");
    }
}
