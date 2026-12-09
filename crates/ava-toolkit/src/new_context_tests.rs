//! `new_context` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;
use std::sync::Arc;

use ava_harness::tool::AgentTool;

use super::{validate_new_context_args, NewContext, NEW_CONTEXT_FILES_MAX, NEW_CONTEXT_NOTE_MAX_CHARS};

#[test]
fn definition_matches_contract() {
    let tool = super::NewContext;
    let def = tool.definition();
    assert_eq!(def.name, "NewContext");
    let desc = def.description.expect("description present");
    // 触发条件与反例清单内嵌（策略全在描述，引擎零强制）。
    assert!(desc.contains("Call NewContext when:"));
    assert!(desc.contains("Do NOT call it when:"));
    assert!(desc.contains("Call it at a clean boundary"));
    // 受理后 run 不终止：下一请求落新窗，任务无缝续跑。
    assert!(desc.contains("the run continues seamlessly"));
    // 免审批元数据。
    let meta = tool.metadata();
    assert_eq!(meta.risk_level, "low");
    assert!(!meta.requires_approval);
}

#[test]
fn validate_accepts_note_with_files_dedup_preserving_order() {
    let (note, files) = validate_new_context_args(&json!({
        "summary": "1) Intent: ship feature\n6) Next: run tests",
        "files": ["b.rs", "a.rs", "b.rs", " a.rs "],
    }))
    .expect("valid args");
    assert_eq!(note, "1) Intent: ship feature\n6) Next: run tests");
    // 去重保序，trim 生效。
    assert_eq!(files, vec!["b.rs".to_string(), "a.rs".to_string()]);
}

#[test]
fn validate_rejects_empty_or_oversized_note() {
    let err = validate_new_context_args(&json!({ "summary": "   " })).expect_err("empty rejected");
    assert!(err.contains("summary is required"));

    let long = "x".repeat(NEW_CONTEXT_NOTE_MAX_CHARS + 1);
    let err = validate_new_context_args(&json!({ "summary": long })).expect_err("oversize rejected");
    assert!(err.contains("too long"));

    let err = validate_new_context_args(&json!({})).expect_err("missing rejected");
    assert!(err.contains("summary is required"));
}

#[test]
fn validate_rejects_oversized_or_non_string_files() {
    let files: Vec<String> = (0..=NEW_CONTEXT_FILES_MAX).map(|i| format!("f{i}.rs")).collect();
    let err = validate_new_context_args(&json!({
        "summary": "note",
        "files": files,
    }))
    .expect_err("over-limit rejected");
    assert!(err.contains("max"));

    let err = validate_new_context_args(&json!({
        "summary": "note",
        "files": ["ok.rs", 3],
    }))
    .expect_err("non-string rejected");
    assert!(err.contains("must be strings"));

    let err = validate_new_context_args(&json!({
        "summary": "note",
        "files": ["  "],
    }))
    .expect_err("empty path rejected");
    assert!(err.contains("non-empty"));
}

#[test]
fn validate_treats_missing_files_as_empty() {
    let (_, files) = validate_new_context_args(&json!({ "summary": "note" })).expect("valid");
    assert!(files.is_empty());
}

#[tokio::test]
async fn execute_falls_back_to_unavailable() {
    let tool = NewContext;
    let call = ava_providers::types::ToolCall {
        id: "t1".into(),
        name: "NewContext".into(),
        arguments: json!({ "summary": "note" }),
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let result = tool
        .execute(&call, &cancel, Arc::new(|_| {}))
        .await
        .expect("fallback ok");
    assert!(!result.terminate);
    assert_eq!(result.details["switched"], false);
}
