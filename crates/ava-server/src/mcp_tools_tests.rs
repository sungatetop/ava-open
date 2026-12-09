//! `mcp_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

/// 测试执行 helper：以原生契约调用工具，返回 details（错误归一为 message 字符串）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(
        &call,
        &CancellationToken::new(),
        Arc::new(|_| {}) as ToolProgressFn,
    )
    .await
    .map(|r| r.details)
    .map_err(|f| f.message)
}

/// 全局 mcp.json 路径经 `AVA_MCP_GLOBAL_PATH` 重定向到临时目录（对齐
/// ava-mcp::config 测试模式），避免污染真实数据目录。
///
/// 环境变量为进程级共享，且 workspace lints 禁止持锁跨 await——故三个工具的
/// 覆盖合并为单个顺序测试，独占该变量从 setup 到 cleanup。
#[tokio::test]
#[serial]
async fn mcp_management_tool_flow() {
    let dir = std::env::temp_dir().join(format!("ava_mcp_tools_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("AVA_MCP_GLOBAL_PATH", dir.join("mcp.json"));
    let mcp = Arc::new(McpManager::new(&dir.join("ws"), false));
    let list = ListMcpServersTool::new(Arc::clone(&mcp));
    let toggle = SetMcpServerEnabledTool::new(Arc::clone(&mcp));
    let add = AddMcpServerTool::new(Arc::clone(&mcp));

    // ═══ ListMcpServers：初始为空，put 后可见 ═══
    let out = run(&list, json!({})).await.unwrap();
    assert_eq!(out["servers"].as_array().unwrap().len(), 0);
    assert!(out["note"].as_str().is_some());
    mcp.put(
        "srv",
        json!({ "command": "echo", "args": ["hi"], "enabled": true }),
    )
    .unwrap();
    let out = run(&list, json!({})).await.unwrap();
    let servers = out["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0]["name"], "srv");
    assert_eq!(servers[0]["transport"], "stdio");
    assert_eq!(servers[0]["enabled"], true);

    // ═══ AddMcpServer：stdio 添加 + 连接测试字段 + 同名拒绝 + overwrite + http ═══
    let out = run(
        &add,
        json!({ "name": "local", "command": "echo", "args": ["hi"] }),
    )
    .await
    .unwrap();
    assert_eq!(out["success"], true);
    assert_eq!(out["replaced"], false);
    let entry = mcp
        .list()
        .into_iter()
        .find(|s| s["name"] == "local")
        .unwrap();
    assert_eq!(entry["transport"], "stdio");
    assert_eq!(entry["args"], json!(["hi"]));
    assert_eq!(entry["enabled"], true);
    // 连接测试为信息性字段（echo 非 MCP server，ok=false 合法）。
    assert!(out["connection"].is_object());

    let out = run(&add, json!({ "name": "local", "command": "echo" }))
        .await
        .unwrap();
    assert!(out["error"].as_str().unwrap().contains("already exists"));
    assert_eq!(out["exists"], true);

    let out = run(
        &add,
        json!({ "name": "local", "command": "echo", "overwrite": true }),
    )
    .await
    .unwrap();
    assert_eq!(out["replaced"], true);
    let entry = mcp
        .list()
        .into_iter()
        .find(|s| s["name"] == "local")
        .unwrap();
    assert_eq!(entry["args"], json!([]));

    let out = run(
        &add,
        json!({ "name": "remote", "url": "http://127.0.0.1:9/mcp" }),
    )
    .await
    .unwrap();
    assert_eq!(out["success"], true);
    let entry = mcp
        .list()
        .into_iter()
        .find(|s| s["name"] == "remote")
        .unwrap();
    assert_eq!(entry["transport"], "http");

    // 缺 command/url：put 校验失败，JSON error 返回；缺 name 返回 Err。
    let out = run(&add, json!({ "name": "bad" })).await.unwrap();
    assert!(out["error"].as_str().is_some());
    assert!(run(&add, json!({ "command": "echo" })).await.is_err());

    // ═══ SetMcpServerEnabled：启停切换 + 未知 server + 缺参数 ═══
    let out = run(&toggle, json!({ "name": "local", "enabled": false }))
        .await
        .unwrap();
    assert_eq!(out["success"], true);
    assert_eq!(out["enabled"], false);
    assert_eq!(mcp.list()[0]["enabled"], false);

    let out = run(&toggle, json!({ "name": "local", "enabled": true }))
        .await
        .unwrap();
    assert_eq!(out["enabled"], true);
    assert_eq!(mcp.list()[0]["enabled"], true);

    let out = run(&toggle, json!({ "name": "nope", "enabled": true }))
        .await
        .unwrap();
    assert!(out["error"].as_str().unwrap().contains("unknown"));

    assert!(run(&toggle, json!({ "name": "local" })).await.is_err());
    assert!(run(&toggle, json!({ "enabled": true })).await.is_err());

    std::env::remove_var("AVA_MCP_GLOBAL_PATH");
    let _ = std::fs::remove_dir_all(&dir);
}
