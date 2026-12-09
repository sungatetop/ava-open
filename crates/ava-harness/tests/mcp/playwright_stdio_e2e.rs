//! 端到端测试：stdio 传输类 MCP 服务器（Playwright）。
//!
//! 覆盖与 standars（HTTP）不同的传输形态——本地 stdio 子进程：
//! - 通过 `npx -y @executeautomation/playwright-mcp-server` 启动子进程；
//! - 验证 `MCPManager` 的 stdio 连接链路（spawn → initialize → tools/list）；
//! - 验证 `MCPToolProvider::build()` 能包装出 `mcp__<server>__<tool>` 工具。
//!
//! 依赖本机 Node.js/npx 与网络（首次 npx 需下载包），不满足则跳过。
//! 运行：`cargo test -p ava-mcp --test playwright_stdio_e2e -- --ignored`

use std::sync::Arc;

use ava_harness::mcp::{MCPManager, MCPServerDef, MCPToolProvider};
use tokio::time::{Duration, timeout};

/// 构造 Playwright stdio server 定义（与用户粘贴的配置一致）。
///
/// Windows 下 `npx` 是 `.cmd`，`TokioChildProcess` 需显式给定可执行文件路径；
/// 这里优先探测常见 npx 安装路径，找不到则回退到裸 `npx`（Linux/macOS 直接用）。
fn playwright_server() -> MCPServerDef {
    let npx = [
        "C:\\nvm4w\\nodejs\\npx.cmd",
        "C:\\Program Files\\nodejs\\npx.cmd",
        "C:\\Program Files (x86)\\nodejs\\npx.cmd",
    ]
    .iter()
    .find(|p| std::path::Path::new(p).exists())
    .map(std::string::ToString::to_string)
    .unwrap_or_else(|| "npx".to_string());

    MCPServerDef {
        name: "Playwright".into(),
        transport: "stdio".into(),
        command: Some(npx),
        args: vec!["-y".into(), "@executeautomation/playwright-mcp-server".into()],
        env: Default::default(),
        enabled: true,
        ..Default::default()
    }
}

/// 通过 MCPManager 连接 stdio Playwright，验证工具列表非空。
#[tokio::test]
#[ignore = "需要本机 npx 与网络下载 playwright-mcp-server"]
async fn playwright_stdio_tools_are_discoverable() {
    let manager = Arc::new(MCPManager::new());
    let server = playwright_server();

    let tools = timeout(Duration::from_secs(120), manager.tools(&server))
        .await
        .expect("timed out connecting to Playwright stdio server")
        .expect("failed to connect to Playwright stdio server");

    assert!(!tools.is_empty(), "Playwright server should expose at least one tool");
    eprintln!("Playwright MCP tools discovered: {}", tools.len());
    for t in &tools {
        eprintln!("  - {}", t.name);
    }
    // 典型 Playwright 工具应存在。
    let names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    assert!(
        names.iter().any(|n| n.contains("navigate") || n.contains("page")),
        "expected a browser navigation/page tool, got: {names:?}"
    );
}

/// 通过 MCPToolProvider 构建 stdio 工具，验证 Tool trait 包装。
#[tokio::test]
#[ignore = "需要本机 npx 与网络下载 playwright-mcp-server"]
async fn playwright_stdio_tools_via_mcp_tool_provider() {
    let manager = Arc::new(MCPManager::new());
    let server = playwright_server();
    let provider = MCPToolProvider::new(manager, vec![server]);

    let tools = timeout(Duration::from_secs(120), provider.build())
        .await
        .expect("timed out building Playwright MCP tools");

    assert!(!tools.is_empty(), "should have at least one Playwright MCP tool");
    for t in &tools {
        let def = t.definition();
        let meta = t.metadata();
        eprintln!(
            "  tool: {} (category={}, risk={}, requires_approval={})",
            def.name, meta.category, meta.risk_level, meta.requires_approval
        );
        assert_eq!(meta.category, "mcp", "MCP tool category should be 'mcp'");
        assert!(
            def.name.starts_with("mcp__Playwright__"),
            "tool name should be namespaced under mcp__Playwright__, got: {}",
            def.name
        );
    }
}
