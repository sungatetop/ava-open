//! `builtin_browser_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// 测试辅助：恒投递失败的 stub 路由器（用于错误路径与取消路径断言）。
fn stub_router() -> Arc<BrowserCommandRouter> {
    Arc::new(BrowserCommandRouter::new(Arc::new(|_frame| {
        Box::pin(async { false })
            as std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>
    })))
}

#[test]
fn split_data_url_parses_media_type_and_data() {
    let (media_type, data) = split_data_url("data:image/jpeg;base64,QUJD").expect("解析失败");
    assert_eq!(media_type, "image/jpeg");
    assert_eq!(data, "QUJD");
}

#[test]
fn split_data_url_defaults_to_png_when_header_empty() {
    let (media_type, data) = split_data_url("data:;base64,QUJD").expect("解析失败");
    assert_eq!(media_type, "image/png");
    assert_eq!(data, "QUJD");
}

#[tokio::test]
async fn native_execute_reports_cancelled_before_work() {
    // 取消令牌已置位：入口直接返回 {cancelled:true}，不触发命令下发。
    let tool = BuiltinBrowserOpenTool::new(stub_router());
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

#[tokio::test]
async fn native_execute_keeps_missing_arg_error_message() {
    // 参数缺失错误文案经 ToolFailure 透传（零漂移）。
    let tool = BuiltinBrowserOpenTool::new(stub_router());
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({}),
    };
    let err = tool
        .execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .expect_err("缺少 url 必须报错");
    assert_eq!(err.message, "缺少 url 参数");
}

#[tokio::test]
async fn native_execute_normalizes_dispatch_failure() {
    // 命令投递失败（桌面端未连接）：String 错误归一为 ToolFailure，文案零漂移。
    let tool = BuiltinBrowserReloadTool::new(stub_router());
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({}),
    };
    let err = tool
        .execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .expect_err("投递失败必须报错");
    assert!(err.message.contains("浏览器不可用"), "{}", err.message);
}

#[test]
fn factory_returns_all_18_native_tools() {
    let tools = BuiltinBrowserTools::new(stub_router()).tools();
    assert_eq!(tools.len(), 18);
    let names: std::collections::HashSet<String> =
        tools.iter().map(|t| t.definition().name).collect();
    for core in BUILTIN_BROWSER_CORE_NAMES {
        assert!(names.contains(*core), "缺少核心工具: {core}");
    }
    // Exec 为内置 webview 写入风险：仍需审批，但 Auto 档直接放行。
    let exec = tools
        .iter()
        .find(|t| t.definition().name == "BuiltinBrowserExec")
        .expect("缺少 BuiltinBrowserExec");
    let metadata = exec.metadata();
    assert_eq!(metadata.risk_level, "write");
    assert!(metadata.requires_approval);
}
