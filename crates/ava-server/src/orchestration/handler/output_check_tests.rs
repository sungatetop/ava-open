//! `output_check` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{OutputFailureStrategy, OutputRetryConfig};

use serde_json::json;

fn decl(name: &str, out_type: OutputVarType) -> DeclaredOutputDef {
    DeclaredOutputDef {
        name: name.into(),
        out_type,
        description: None,
        required: true,
        failure: OutputFailureStrategy::default(),
    }
}

#[test]
fn type_check_matches_json_kinds() {
    assert!(type_check(&json!("hi"), OutputVarType::String).is_ok());
    assert!(type_check(&json!(3.5), OutputVarType::Number).is_ok());
    assert!(type_check(&json!(true), OutputVarType::Boolean).is_ok());
    assert!(type_check(&json!({"a": 1}), OutputVarType::Object).is_ok());
    assert!(type_check(&json!([1, 2]), OutputVarType::Array).is_ok());
    assert!(type_check(&json!("hi"), OutputVarType::Number).is_err());
    assert!(type_check(&json!(null), OutputVarType::String).is_err());
}

#[test]
fn check_declared_outputs_splits_ok_and_failures() {
    let decls = vec![
        decl("summary", OutputVarType::String),
        decl("score", OutputVarType::Number),
        DeclaredOutputDef {
            name: "tag".into(),
            out_type: OutputVarType::String,
            description: None,
            required: false,
            failure: OutputFailureStrategy::default(),
        },
    ];
    let payload = json!({"summary": "ok", "score": "not-a-number"});
    let (ok, failures) = check_declared_outputs(&decls, &payload);
    assert_eq!(ok.len(), 1);
    assert_eq!(ok["summary"], json!("ok"));
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].name, "score");
    assert!(failures[0].reason.contains("number"));
    // 非必填缺失透明省略，不算失败。
    let (ok, failures) = check_declared_outputs(&decls, &json!({"summary": "s", "score": 1}));
    assert_eq!(ok.len(), 2);
    assert!(failures.is_empty());
}

#[test]
fn check_declared_outputs_missing_required_fails() {
    let decls = vec![decl("summary", OutputVarType::String)];
    let (ok, failures) = check_declared_outputs(&decls, &json!({}));
    assert!(ok.is_empty());
    assert_eq!(failures.len(), 1);
    assert!(failures[0].reason.contains("必填"));
}

#[test]
fn json_schema_maps_types_and_required() {
    let decls = vec![
        DeclaredOutputDef {
            name: "summary".into(),
            out_type: OutputVarType::String,
            description: Some("一句话总结".into()),
            required: true,
            failure: OutputFailureStrategy::default(),
        },
        DeclaredOutputDef {
            name: "extra".into(),
            out_type: OutputVarType::Array,
            description: None,
            required: false,
            failure: OutputFailureStrategy::default(),
        },
    ];
    let schema = declared_outputs_json_schema(&decls);
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["properties"]["summary"]["type"], "string");
    assert_eq!(schema["properties"]["summary"]["description"], "一句话总结");
    assert_eq!(schema["properties"]["extra"]["type"], "array");
    assert_eq!(schema["required"], json!(["summary"]));
    assert_eq!(schema["additionalProperties"], false);
}

#[test]
fn extract_json_object_plain_fenced_and_noisy() {
    // 纯 JSON。
    assert_eq!(extract_json_object(r#"{"a": 1}"#), Some(json!({"a": 1})));
    // fenced block + 前后叙述。
    let noisy = "结果如下：\n```json\n{\"a\": 1, \"b\": \"x\"}\n```\n以上。";
    assert_eq!(extract_json_object(noisy), Some(json!({"a": 1, "b": "x"})));
    // 字符串字面量内的花括号不计深度。
    let tricky = r#"前言 {"s": "含 } 与 { 的字符串"} 后记"#;
    assert_eq!(
        extract_json_object(tricky),
        Some(json!({"s": "含 } 与 { 的字符串"}))
    );
    // 无对象 → None。
    assert_eq!(extract_json_object("没有任何 JSON"), None);
}

#[test]
fn output_contract_instruction_embeds_schema() {
    let decls = vec![decl("summary", OutputVarType::String)];
    let instr = output_contract_instruction(&decls);
    assert!(instr.contains("输出契约"));
    assert!(instr.contains("\"summary\""));
    assert!(instr.contains("JSON 对象"));
}

#[test]
fn summarize_failures_joins_reasons() {
    let failures = vec![
        OutputFailure {
            name: "a".into(),
            reason: "必填输出缺失".into(),
        },
        OutputFailure {
            name: "b".into(),
            reason: "期望 number".into(),
        },
    ];
    assert_eq!(
        summarize_failures(&failures),
        "a(必填输出缺失)、b(期望 number)"
    );
}

#[test]
fn decide_retries_until_max_budget() {
    let mut d = decl("a", OutputVarType::String);
    d.failure.retry = OutputRetryConfig {
        enabled: true,
        max_retries: 2,
    };
    let failures = vec![OutputFailure {
        name: "a".into(),
        reason: "bad".into(),
    }];
    assert_eq!(
        decide_output_failures(&[d.clone()], &failures, 0),
        OutputDecision::Retry { next_attempt: 1 }
    );
    assert_eq!(
        decide_output_failures(&[d.clone()], &failures, 1),
        OutputDecision::Retry { next_attempt: 2 }
    );
    // 预算耗尽：默认策略 stop。
    assert_eq!(
        decide_output_failures(&[d], &failures, 2),
        OutputDecision::Stop
    );
}

#[test]
fn decide_budget_takes_max_across_failures() {
    let mut a = decl("a", OutputVarType::String);
    a.failure.retry = OutputRetryConfig {
        enabled: true,
        max_retries: 3,
    };
    let b = decl("b", OutputVarType::Number);
    let failures = vec![
        OutputFailure {
            name: "a".into(),
            reason: "x".into(),
        },
        OutputFailure {
            name: "b".into(),
            reason: "y".into(),
        },
    ];
    // a 预算 3，b 未启用 → 整体重试预算取 max=3。
    assert_eq!(
        decide_output_failures(&[a, b], &failures, 2),
        OutputDecision::Retry { next_attempt: 3 }
    );
}

#[test]
fn decide_terminal_precedence_fail_branch_wins() {
    let mut a = decl("a", OutputVarType::String);
    a.failure.on_failure = OutputFailureAction::UseDefault;
    a.failure.default_value = Some(json!("fallback"));
    let mut b = decl("b", OutputVarType::Number);
    b.failure.on_failure = OutputFailureAction::FailBranch;
    let failures = vec![
        OutputFailure {
            name: "a".into(),
            reason: "x".into(),
        },
        OutputFailure {
            name: "b".into(),
            reason: "y".into(),
        },
    ];
    assert_eq!(
        decide_output_failures(&[a, b], &failures, 0),
        OutputDecision::FailBranch
    );
}

#[test]
fn decide_use_default_merges_only_declared_defaults() {
    let mut a = decl("a", OutputVarType::String);
    a.failure.on_failure = OutputFailureAction::UseDefault;
    a.failure.default_value = Some(json!("fallback"));
    let mut b = decl("b", OutputVarType::Number);
    b.failure.on_failure = OutputFailureAction::Stop;
    let failures = vec![OutputFailure {
        name: "a".into(),
        reason: "x".into(),
    }];
    // 仅 a 失败且声明 UseDefault → 合并默认值。
    assert_eq!(
        decide_output_failures(&[a.clone(), b], &failures, 0),
        OutputDecision::UseDefault(vec![("a".into(), json!("fallback"))])
    );
    // 空失败列表兜底 Stop。
    assert_eq!(decide_output_failures(&[a], &[], 0), OutputDecision::Stop);
}
