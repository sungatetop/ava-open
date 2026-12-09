//! `plan` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::Value;
use std::sync::Arc;

/// 测试执行辅助：返回 details（Err 映射回 message，保持旧断言语义）。
async fn run(tool: &dyn AgentTool, arguments: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

#[test]
fn propose_plan_definition_carries_plan_schema() {
    let tool = ProposePlan;
    let def = tool.definition();
    assert_eq!(def.name, "ProposePlan");
    assert!(def.description.is_some());
    let schema = def.input_schema;
    assert_eq!(schema["properties"]["plan"]["type"], "string");
}

#[test]
fn enter_plan_mode_definition_matches_contract() {
    let tool = EnterPlanMode;
    let def = tool.definition();
    assert_eq!(def.name, "EnterPlanMode");
    assert!(def.description.is_some());
    // 无输入参数。
    assert_eq!(def.input_schema["properties"], json!({}));
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "medium");
    // 进入规划模式无需审批；审批点只有 ProposePlan。
    assert!(!meta.requires_approval);
    assert_eq!(meta.category, "planning");
}

#[tokio::test]
async fn enter_plan_mode_execute_falls_back_to_unavailable() {
    let result = run(&EnterPlanMode, json!({})).await.expect("execute ok");
    assert_eq!(result["entered"], json!(false));
    assert!(result["error"]
        .as_str()
        .unwrap_or_default()
        .contains("isn't available"));
}
