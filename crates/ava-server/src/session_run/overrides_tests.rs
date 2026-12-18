//! `session_run` 覆盖槽纯函数单元测试（经 `#[path]` 挂载为兄弟测试模块）：
//! `TurnOverrides` 提取/合并往返（投递侧表 ↔ 装配重建）、`RequestBaseline`
//! 基线快照（per-step refresh 比对锚点）、`filter_definitions` 工具定义面
//! 三重过滤（镜像 `apply_tool_face`：allowlist 保留 → blocked 剔除 →
//! `mcp__<server>__` 前缀按 server 白名单收敛）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use ava_providers::{InputContentBlock, ReasoningEffort, ToolDefinition};

use super::*;

/// 携带全部覆盖字段的 `RunInput` 样例（`content`/`queue_id` 走主输入路径）。
fn full_input() -> RunInput {
    RunInput {
        content: vec![InputContentBlock::Text { text: "hi".into() }],
        queue_id: Some("q1".into()),
        meta_contexts: vec!["meta".into()],
        model: Some("prov:model".into()),
        reasoning_effort: Some(ReasoningEffort::High),
        agent_prompt: Some("agent".into()),
        source: RunSource::Meta,
        goal_round: None,
        temperature: Some(0.7),
        max_output_tokens: Some(4096),
        tool_allowlist: Some(vec!["Read".into()]),
        blocked_tools: vec!["Write".into()],
        mcp_servers: Some(vec!["srv".into()]),
        output_tool: Some(serde_json::json!({"type": "object"})),
        tool_search_mode: crate::assembly::ToolSearchMode::Off,
        force: true,
    }
}

/// 工具定义样例（name 驱动过滤断言）。
fn def(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        description: None,
        input_schema: serde_json::json!({"type": "object"}),
    }
}

#[test]
fn from_input_then_apply_round_trips_override_fields() {
    let overrides = TurnOverrides::from_input(&full_input());
    let rebuilt = overrides.apply(RunInput::default());
    assert_eq!(rebuilt.meta_contexts, vec!["meta".to_string()]);
    assert_eq!(rebuilt.model.as_deref(), Some("prov:model"));
    assert_eq!(rebuilt.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(rebuilt.agent_prompt.as_deref(), Some("agent"));
    assert_eq!(rebuilt.source, RunSource::Meta);
    assert_eq!(rebuilt.temperature, Some(0.7));
    assert_eq!(rebuilt.max_output_tokens, Some(4096));
    assert_eq!(rebuilt.tool_allowlist, Some(vec!["Read".to_string()]));
    assert_eq!(rebuilt.blocked_tools, vec!["Write".to_string()]);
    assert_eq!(rebuilt.mcp_servers, Some(vec!["srv".to_string()]));
    assert_eq!(
        rebuilt.output_tool,
        Some(serde_json::json!({"type": "object"}))
    );
    assert_eq!(
        rebuilt.tool_search_mode,
        crate::assembly::ToolSearchMode::Off
    );
    assert!(rebuilt.force);
}

#[test]
fn override_slot_does_not_touch_main_input_fields() {
    // content/queue_id 不进覆盖槽（走 follow-up 主输入路径）：Default 基底
    // 合并后主输入字段不被投递样例污染。
    let rebuilt = TurnOverrides::from_input(&full_input()).apply(RunInput::default());
    assert!(rebuilt.content.is_empty());
    assert_eq!(rebuilt.queue_id, None);
}

#[test]
fn default_overrides_apply_reduces_to_default_face() {
    // 默认槽（投递侧表 miss 兜底，`refresh_turn_slot` 写入
    // `TurnOverrides::default()`）：apply 后回落默认面。
    let rebuilt = TurnOverrides::default().apply(full_input());
    assert!(rebuilt.meta_contexts.is_empty());
    assert_eq!(rebuilt.model, None);
    assert_eq!(rebuilt.reasoning_effort, None);
    assert_eq!(rebuilt.agent_prompt, None);
    assert_eq!(rebuilt.source, RunSource::User);
    assert_eq!(rebuilt.temperature, None);
    assert_eq!(rebuilt.max_output_tokens, None);
    assert_eq!(rebuilt.tool_allowlist, None);
    assert!(rebuilt.blocked_tools.is_empty());
    assert_eq!(rebuilt.mcp_servers, None);
    assert_eq!(rebuilt.output_tool, None);
    assert_eq!(
        rebuilt.tool_search_mode,
        crate::assembly::ToolSearchMode::Always
    );
    assert!(!rebuilt.force);
}

#[test]
fn request_baseline_snapshots_model_and_tool_face() {
    let slot = TurnOverrides::from_input(&full_input());
    let baseline = RequestBaseline::from_slot(&slot, "prov");
    assert_eq!(baseline.provider_name, "prov");
    assert_eq!(baseline.model_input.as_deref(), Some("prov:model"));
    assert_eq!(baseline.allowlist, Some(vec!["Read".to_string()]));
    assert_eq!(baseline.blocked, vec!["Write".to_string()]);
    assert_eq!(baseline.mcp_servers, Some(vec!["srv".to_string()]));
}

#[test]
fn allowlist_keeps_only_listed_tools_ignoring_blocked_and_mcp() {
    // allowlist 分支：仅保留名单内工具（blocked / mcp_servers 不参与，镜像
    // `apply_tool_face` 语义路由优先级）。
    let slot = TurnOverrides {
        tool_allowlist: Some(vec!["Read".into()]),
        blocked_tools: vec!["Bash".into()],
        mcp_servers: Some(vec![]),
        ..TurnOverrides::default()
    };
    let filtered = filter_definitions(
        &slot,
        vec![
            def("Read"),
            def("Bash"),
            def("mcp__srv__tool"),
            def("Write"),
        ],
    );
    let names: Vec<&str> = filtered.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["Read"]);
}

#[test]
fn blocked_tools_removed_without_allowlist() {
    let slot = TurnOverrides {
        blocked_tools: vec!["Bash".into()],
        ..TurnOverrides::default()
    };
    let filtered = filter_definitions(&slot, vec![def("Read"), def("Bash"), def("Write")]);
    let names: Vec<&str> = filtered.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["Read", "Write"]);
}

#[test]
fn mcp_prefix_filtered_by_server_whitelist() {
    // mcp_servers 白名单收敛 `mcp__<server>__` 前缀工具；core 工具不受影响。
    let slot = TurnOverrides {
        mcp_servers: Some(vec!["srv".into()]),
        ..TurnOverrides::default()
    };
    let filtered = filter_definitions(
        &slot,
        vec![def("Read"), def("mcp__srv__alpha"), def("mcp__other__beta")],
    );
    let names: Vec<&str> = filtered.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["Read", "mcp__srv__alpha"]);
}

#[test]
fn mcp_servers_none_keeps_all_mcp_tools() {
    // `None` 不限制 MCP 面（前缀工具全保留）。
    let slot = TurnOverrides::default();
    let filtered = filter_definitions(
        &slot,
        vec![def("Read"), def("mcp__srv__alpha"), def("mcp__other__beta")],
    );
    assert_eq!(filtered.len(), 3);
}

#[test]
fn empty_mcp_whitelist_drops_all_mcp_tools() {
    // 空白名单（语义路由空列表）收敛掉全部 MCP 工具。
    let slot = TurnOverrides {
        mcp_servers: Some(vec![]),
        ..TurnOverrides::default()
    };
    let filtered = filter_definitions(&slot, vec![def("Read"), def("mcp__srv__alpha")]);
    let names: Vec<&str> = filtered.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["Read"]);
}
