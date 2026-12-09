//! `browser_control_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::tools::ToolRegistry;
use serial_test::serial;

/// 测试辅助：直接执行原生工具，取 `details`（错误降为 message 文本）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|e| e.message)
}

#[test]
#[serial]
fn screenshot_result_normalizes_to_image_block() {
    // 成功结果规范化为统一 ToolResult 规范的标准图片块（media_type 与 format 一致）。
    let r = DaemonCommandResult {
        ok: true,
        data: Some(json!({ "data": "iVBORw0KGgoAAA" })),
        error: None,
    };
    let out = screenshot_result(r, "png");
    assert_eq!(
        out,
        json!({
            "type": "image",
            "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgoAAA" },
        })
    );
}

#[test]
#[serial]
fn screenshot_result_keeps_error_shape() {
    // 失败结果保持 {ok:false, error} 结构，供前端错误渲染。
    let r = DaemonCommandResult {
        ok: false,
        data: None,
        error: Some("扩展未连接".into()),
    };
    let out = screenshot_result(r, "png");
    assert_eq!(out, json!({ "ok": false, "error": "扩展未连接" }));
}

#[test]
#[serial]
fn screenshot_result_falls_back_when_daemon_data_missing() {
    // daemon 未回填截图数据（协议异常）：回退原始包装，便于排查。
    let r = DaemonCommandResult {
        ok: true,
        data: Some(json!({})),
        error: None,
    };
    let out = screenshot_result(r, "png");
    assert_eq!(
        out,
        json!({ "ok": true, "message": "截图完成", "data": { } })
    );
}

#[test]
#[serial]
fn exec_tool_is_medium_risk_requiring_approval() {
    // 真实浏览器执行脚本跑在用户已登录会话中：Exec 风险，需审批。
    let service = Arc::new(BrowserControlService::new(
        crate::browser_control::DEFAULT_DAEMON_PORT,
    ));
    let tools = BrowserControlTools::new(service).tools();
    let exec = tools
        .iter()
        .find(|t| t.definition().name == "BrowserControlExec")
        .expect("缺少 BrowserControlExec");
    let metadata = exec.metadata();
    assert_eq!(metadata.risk_level, "medium");
    assert!(metadata.requires_approval);
}

#[tokio::test]
#[serial]
async fn native_execute_keeps_readiness_error_message() {
    // 原生执行路径：daemon 未运行时 check_readiness 错误文案经 ToolFailure 透传（零漂移）。
    // 用隔离端口保证 ping 必失败（不依赖本机是否有真实 daemon 残留，环境解耦）。
    let service = Arc::new(BrowserControlService::new(1));
    let tool = BrowserControlNavigateTool::new(service);
    let err = run(&tool, json!({ "url": "https://example.com" }))
        .await
        .unwrap_err();
    assert!(err.contains("浏览器控制服务未运行"), "{err}");
}

#[tokio::test]
#[serial]
async fn native_execute_reports_cancelled_before_work() {
    // 取消令牌已置位：入口直接返回 {cancelled:true}，不触发 readiness 检查。
    let service = Arc::new(BrowserControlService::new(
        crate::browser_control::DEFAULT_DAEMON_PORT,
    ));
    let tool = BrowserControlNavigateTool::new(service);
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({}),
    };
    let token = CancellationToken::new();
    token.cancel();
    let out = tool.execute(&call, &token, Arc::new(|_| {})).await.unwrap();
    assert_eq!(out.details, json!({ "cancelled": true }));
}

#[test]
#[serial]
fn builtin_registry_merges_meta_and_browser_tools() {
    let service = Arc::new(BrowserControlService::new(
        crate::browser_control::DEFAULT_DAEMON_PORT,
    ));
    // 原生工具直传（批次 A 收口后 builtin_registry 收原生 extra_tools）。
    let browser_tools: Vec<Arc<dyn AgentTool>> = BrowserControlTools::new(service).tools();
    let workspace = Arc::new(ava_toolkit::Workspace::new(std::env::temp_dir()));
    let todo_store =
        std::env::temp_dir().join(format!("ava_server_browser_todo_{}", std::process::id()));
    let registry = ava_toolkit::builtin_registry(
        workspace,
        ava_toolkit::jobs::SessionId::new("test"),
        browser_tools,
        todo_store,
    );
    let names: std::collections::HashSet<String> =
        registry.schemas().into_iter().map(|d| d.name).collect();
    // 元工具已注册。
    assert!(names.contains("ToolSearch"), "缺少工具: ToolSearch");
    assert!(
        names.contains("ExecuteDeferredTool"),
        "缺少工具: ExecuteDeferredTool"
    );
    // 全部 14 个浏览器控制工具已注册（修复前 extra_tools 被丢弃，此断言会失败）。
    for tool in [
        "BrowserControlStatus",
        "BrowserControlNavigate",
        "BrowserControlExec",
        "BrowserControlTabsList",
        "BrowserControlTabsCreate",
        "BrowserControlTabsClose",
        "BrowserControlTabsActivate",
        "BrowserControlScreenshot",
        "BrowserControlCdp",
        "BrowserControlInsertText",
        "BrowserControlSetFileInput",
        "BrowserControlAccessibility",
        "BrowserControlNetworkCapture",
        "BrowserControlCloseWindow",
    ] {
        assert!(names.contains(tool), "缺少浏览器工具: {tool}");
    }
    // 浏览器控制入口工具暴露面为 Direct（可直接调用）；其余原子操作（如 cdp）为 Deferred。
    assert!(ava_toolkit::core_tools::is_core_tool(
        "BrowserControlNavigate"
    ));
    assert!(!ava_toolkit::core_tools::is_core_tool("BrowserControlCdp"));
    // 元工具暴露面为 Direct。
    assert!(ava_toolkit::core_tools::is_core_tool("ToolSearch"));
    assert!(ava_toolkit::core_tools::is_core_tool("ExecuteDeferredTool"));
}
