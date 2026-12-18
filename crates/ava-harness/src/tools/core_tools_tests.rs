//! `core_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn core_list_contains_meta_tools() {
    // 元工具必须始终直出（工具发现/执行的一等公民）。
    assert!(is_core_tool("ToolSearch"));
    assert!(is_core_tool("ExecuteDeferredTool"));
    assert!(is_core_tool("ToolSuggest"));
}

#[test]
fn core_list_contains_platform_shell_names() {
    // RunShell 注册名按平台为 PowerShell（Windows）/ Bash（Unix），名单两者都含。
    assert!(is_core_tool("PowerShell"));
    assert!(is_core_tool("Bash"));
}

#[test]
fn core_list_contains_uia_desktop_tools() {
    // UIA 语义化桌面操作始终直出（仅 Windows 实际注册；非 Windows 名单多出无副作用）。
    assert!(is_core_tool("ListApps"));
    assert!(is_core_tool("UiSnapshot"));
    assert!(is_core_tool("UiAction"));
}

#[test]
fn core_list_contains_key_builtin_tools() {
    for name in ["ReadFile", "EditFile", "WriteFile", "ListDir", "Glob", "Grep", "TodoWrite"] {
        assert!(is_core_tool(name), "missing core tool: {name}");
    }
}

#[test]
fn core_list_contains_context_status_tool() {
    // 上下文感知工具始终直出（一等工具定位）。
    assert!(is_core_tool("GetContextRemaining"));
}

#[test]
fn core_list_contains_present_tool() {
    // 交付展示始终直出：主会话/群聊/团队共用，Present 成功即宣告交付，
    // 不应依赖 ToolSearch 延迟发现。
    assert!(is_core_tool("Present"));
}

#[test]
fn non_core_tools_are_deferred() {
    // 默认延迟化的工具：请求目录、记忆、worktree、MCP、goal 等（无历史 Direct 覆写）。
    for name in [
        "RequestDirectory",
        "SaveMemory",
        "RecallMemory",
        "EnterWorktree",
        "GetGoal",
        "UpdateGoal",
        "BrowserControlCdp",
        "CreateExpertAgent",
    ] {
        assert!(!is_core_tool(name), "unexpected core tool: {name}");
    }
}

#[test]
fn scenario_tools_are_not_global_core() {
    // 群聊 / 智能体团队工具仅在对应场景启用（Registry::with_scenario_tools），
    // 不得进入全局名单——否则普通会话若注册即直出，破坏场景隔离。
    let scenario_tools = [
        // 群聊（ava-server group_tools.rs）
        "SendGroupMessage",
        "UploadGroupFile",
        "DownloadGroupFile",
        "ListGroupFiles",
        "ListGroupMembers",
        "QueryGroupMessages",
        // 智能体团队（ava-server agent_team/tools.rs）
        "TeamTaskCreate",
        "TeamTaskList",
        "TeamTaskClaim",
        "TeamTaskUpdate",
        "TeamTaskReview",
        "TeamTaskPlanWrite",
        "ConsensusDraftWrite",
        "ConsensusRead",
        "ConsensusReview",
        "ConsensusConclude",
    ];
    for name in scenario_tools {
        assert!(!is_core_tool(name), "scenario tool must not be global core: {name}");
    }
}

#[test]
fn core_list_has_no_duplicates() {
    let mut names = core_tool_names().to_vec();
    let total = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), total, "duplicate entries in core tool list");
}
