//! `web_search_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

/// 测试辅助：恒投递失败的 stub 路由器（对齐 builtin_browser_tools 测试）。
fn stub_router() -> Arc<BrowserCommandRouter> {
    Arc::new(BrowserCommandRouter::new(Arc::new(|_frame| {
        Box::pin(async { false })
            as std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>
    })))
}

/// 测试辅助：未绑定座位的工具实例（诊断落盘回退公共根；测试不触解析路径）。
fn test_tool() -> WebSearchTool {
    WebSearchTool::new(
        stub_router(),
        crate::seat::SeatSlot::new(),
        std::env::temp_dir(),
    )
}

#[test]
fn definition_name_is_web_search() {
    let tool = test_tool();
    assert_eq!(tool.definition().name, "WebSearch");
}

#[test]
fn search_tab_id_is_prefixed_and_unique() {
    let a = new_search_tab_id();
    let b = new_search_tab_id();
    assert!(a.starts_with(SEARCH_TAB_PREFIX));
    assert!(b.starts_with(SEARCH_TAB_PREFIX));
    assert_ne!(a, b);
}

#[tokio::test]
async fn missing_query_errors() {
    let tool = test_tool();
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({}),
    };
    let err = tool
        .execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .unwrap_err();
    assert_eq!(err.message, "缺少 query 参数");
}

#[tokio::test]
async fn cancelled_returns_marker() {
    let tool = test_tool();
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({ "query": "rust" }),
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = tool
        .execute(&call, &cancel, Arc::new(|_| {}))
        .await
        .unwrap();
    assert_eq!(out.details["cancelled"], true);
}
