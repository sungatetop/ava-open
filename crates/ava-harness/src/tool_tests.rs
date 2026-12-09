//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use serde_json::json;

/// 最小工具桩：`execute` 按 `fail` 返回参数回显或固定错误（原生契约测试用）。
struct StubTool {
    fail: bool,
}

impl AgentTool for StubTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "stub".to_string(),
            description: Some("stub tool".to_string()),
            input_schema: json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                Err(ToolFailure::message("boom"))
            } else {
                Ok(AgentToolResult {
                    content: vec![ContentBlock::Text { text: arguments.to_string() }],
                    details: arguments,
                    terminate: false,
                    added_tool_names: Vec::new(),
                })
            }
        })
    }
}

fn stub_call(arguments: serde_json::Value) -> ToolCall {
    ToolCall { id: "call-1".to_string(), name: "stub".to_string(), arguments }
}

#[tokio::test]
async fn native_stub_execute_err_yields_tool_failure() {
    let stub = StubTool { fail: true };
    let call = stub_call(json!({}));
    let result = stub.execute(&call, &CancellationToken::new(), Arc::new(|_| {})).await;
    assert_eq!(result, Err(ToolFailure::message("boom")));
}

#[tokio::test]
async fn native_stub_execute_wraps_value() {
    let stub = StubTool { fail: false };
    let arguments = json!({"echo": 1});
    let call = stub_call(arguments.clone());
    let result = stub
        .execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .unwrap();
    assert_eq!(
        result,
        AgentToolResult {
            content: vec![ContentBlock::Text { text: arguments.to_string() }],
            details: arguments,
            terminate: false,
            added_tool_names: Vec::new(),
        }
    );
}
