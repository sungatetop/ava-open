//! 端到端测试：连接到 standars MCP 服务器并验证工具可用。
//!
//! 需要网络访问 `http://spec.e-tunnel.cn/mcp`，若服务器不可达则跳过。
//! 运行：`cargo test -p ava-mcp --test standars_e2e -- --ignored`

use std::sync::Arc;

use ava_harness::mcp::{MCPManager, MCPServerDef};
use tokio::time::{Duration, timeout};

/// 连接到 standars 服务器并验证工具列表非空。
#[tokio::test]
#[ignore = "需要网络访问 standars MCP 服务器"]
async fn standars_tools_are_discoverable() {
    let server = MCPServerDef {
        name: "standars".into(),
        transport: "http".into(),
        url: Some("http://spec.e-tunnel.cn/mcp".into()),
        headers: {
            let mut h = std::collections::HashMap::new();
            h.insert(
                "Authorization".into(),
                "Bearer sk-redacted-for-open-source".into(),
            );
            h
        },
        enabled: true,
        ..Default::default()
    };

    let manager = Arc::new(MCPManager::new());

    let tools = timeout(Duration::from_secs(15), manager.tools(&server))
        .await
        .expect("timed out connecting to standars server")
        .expect("failed to connect to standars server");

    assert!(!tools.is_empty(), "standars server should expose at least one tool");
    eprintln!("standars MCP tools discovered: {}", tools.len());
    for t in &tools {
        eprintln!("  - {}: {}", t.name, t.description.as_deref().unwrap_or(""));
    }
}

/// 连接到 standars 服务器并调用 search_standards 工具。
#[tokio::test]
#[ignore = "需要网络访问 standars MCP 服务器"]
async fn standars_tool_call_works() {
    let server = MCPServerDef {
        name: "standars".into(),
        transport: "http".into(),
        url: Some("http://spec.e-tunnel.cn/mcp".into()),
        headers: {
            let mut h = std::collections::HashMap::new();
            h.insert(
                "Authorization".into(),
                "Bearer sk-redacted-for-open-source".into(),
            );
            h
        },
        enabled: true,
        ..Default::default()
    };

    let manager = Arc::new(MCPManager::new());

    let tools = timeout(Duration::from_secs(15), manager.tools(&server))
        .await
        .expect("timed out connecting to standars server")
        .expect("failed to connect to standars server");

    assert!(!tools.is_empty(), "standars server should expose at least one tool");

    // 尝试调用第一个工具（search_standards 或类似名称）
    let tool_name = &tools[0].name;
    let args = serde_json::json!({
        "query": "测试查询"
    });

    let result = timeout(
        Duration::from_secs(30),
        manager.call(&server, tool_name, args),
    )
    .await
    .expect("timed out calling tool")
    .expect("tool call failed");

    let text = ava_harness::mcp::extract_tool_result_text(&result);
    eprintln!("tool '{tool_name}' result: {text}");
    assert!(!text.is_empty(), "tool result should not be empty");
}

/// 通过 MCPToolProvider 构建工具列表并验证 Tool trait 实现。
#[tokio::test]
#[ignore = "需要网络访问 standars MCP 服务器"]
async fn standars_tools_via_mcp_tool_provider() {
    let server = MCPServerDef {
        name: "standars".into(),
        transport: "http".into(),
        url: Some("http://spec.e-tunnel.cn/mcp".into()),
        headers: {
            let mut h = std::collections::HashMap::new();
            h.insert(
                "Authorization".into(),
                "Bearer sk-redacted-for-open-source".into(),
            );
            h
        },
        enabled: true,
        ..Default::default()
    };

    let manager = Arc::new(MCPManager::new());
    let provider = ava_harness::mcp::MCPToolProvider::new(manager, vec![server]);

    let tools = timeout(Duration::from_secs(15), provider.build())
        .await
        .expect("timed out building MCP tools");

    assert!(!tools.is_empty(), "should have at least one MCP tool");
    for t in &tools {
        let def = t.definition();
        let meta = t.metadata();
        eprintln!("  tool: {} (category={}, risk={})", def.name, meta.category, meta.risk_level);
        assert_eq!(meta.category, "mcp", "MCP tool category should be 'mcp'");
        assert!(def.name.starts_with("mcp__"), "MCP tool name should start with 'mcp__'");
    }
}