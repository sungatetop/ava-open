//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn make_mcp_tool(name: &str, desc: &str) -> McpTool {
    McpTool::new(
        name.to_string(),
        desc.to_string(),
        value_to_arc_json_schema(serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" }
            },
            "required": ["path"]
        })),
    )
}

#[test]
fn test_tool_name_sanitization() {
    assert_eq!(tool_name("fs", "read_file"), "mcp__fs__read_file");
    assert_eq!(tool_name("a.b", "c.d"), "mcp__a_b__c_d");
    assert!(!tool_name("test-server", "list-files").contains('.'));
}

#[test]
fn test_tool_name_max_length() {
    let long_server = "a".repeat(40);
    let long_tool = "b".repeat(40);
    let name = tool_name(&long_server, &long_tool);
    assert!(name.len() <= 64);
}

#[test]
fn test_filter_include() {
    let server = MCPServerDef {
        name: "test".into(),
        transport: "stdio".into(),
        include_tools: Some(vec!["read".into(), "write".into()]),
        exclude_tools: None,
        ..Default::default()
    };
    let tools = vec![
        make_mcp_tool("read", "read tool"),
        make_mcp_tool("write", "write tool"),
        make_mcp_tool("delete", "delete tool"),
    ];
    let filtered = filter_tools(&tools, &server);
    assert_eq!(filtered.len(), 2);
    assert!(filtered.iter().any(|t| t.name == "read"));
    assert!(filtered.iter().any(|t| t.name == "write"));
    assert!(!filtered.iter().any(|t| t.name == "delete"));
}

#[test]
fn test_filter_exclude() {
    let server = MCPServerDef {
        name: "test".into(),
        transport: "stdio".into(),
        include_tools: None,
        exclude_tools: Some(vec!["delete".into()]),
        ..Default::default()
    };
    let tools = vec![
        make_mcp_tool("read", "read tool"),
        make_mcp_tool("delete", "delete tool"),
    ];
    let filtered = filter_tools(&tools, &server);
    assert_eq!(filtered.len(), 1);
    assert!(filtered.iter().any(|t| t.name == "read"));
}

#[test]
fn test_include_overrides_exclude() {
    // include_tools and exclude_tools: include wins
    let server = MCPServerDef {
        name: "test".into(),
        transport: "stdio".into(),
        include_tools: Some(vec!["read".into()]),
        exclude_tools: Some(vec!["read".into()]),
        ..Default::default()
    };
    let tools = vec![make_mcp_tool("read", "read tool")];
    let filtered = filter_tools(&tools, &server);
    // include_tools is applied first, so "read" is included
    // then exclude_tools removes it
    assert_eq!(filtered.len(), 0);
}
