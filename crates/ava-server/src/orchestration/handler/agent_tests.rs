//! `agent` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{OutputFailureStrategy, OutputVarType};
use serde_json::json;
use std::collections::HashMap;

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
fn all_outputs_failed_covers_every_declaration() {
    let decls = vec![
        decl("summary", OutputVarType::String),
        decl("score", OutputVarType::Number),
    ];
    let failures = all_outputs_failed(&decls, "根解析失败");
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[0].name, "summary");
    assert_eq!(failures[1].reason, "根解析失败");
    // 空声明 → 空失败列表（决策器兜底 Stop，不 panic）。
    assert!(all_outputs_failed(&[], "x").is_empty());
}

#[test]
fn compose_prompt_explicit_graph_ref_resolved_from_pool() {
    let pool = HashMap::from([(
        "agent_1".to_string(),
        json!({"text": "结果A", "__matched_port": "text"}),
    )]);
    let input = json!({"inputs": {"start": {"content": "hello"}}, "__meta": {"nodes": {}}});
    let out = compose_agent_prompt("总结 {{#agent_1.text#}}", None, &pool, &input);
    assert_eq!(out, "总结 结果A");
}

#[test]
fn compose_prompt_named_variable_selector() {
    let pool = HashMap::from([("start".to_string(), json!({"content": "你好"}))]);
    let sels = [AgentVariableSelector {
        variable: "q".to_string(),
        value_selector: vec!["start".to_string(), "content".to_string()],
    }];
    let out = compose_agent_prompt("基于 {{q}} 回答", Some(&sels), &pool, &json!({}));
    assert_eq!(out, "基于 你好 回答");
}

#[test]
fn compose_prompt_falls_back_to_legacy_chain_without_refs() {
    let input = json!({"inputs": {"n1": {"text": "上游输出"}}});
    let out = compose_agent_prompt("处理以下内容", None, &HashMap::new(), &input);
    assert!(out.contains("处理以下内容"));
    assert!(out.contains("上游输出"));
}

#[test]
fn compose_prompt_unresolved_ref_keeps_literal() {
    let input = json!({"inputs": {"n1": {"text": "上游输出"}}});
    let out = compose_agent_prompt("总结 {{#ghost.text#}}", None, &HashMap::new(), &input);
    // 显式引用存在但未命中：保留字面量（Dify 语义），不回退隐式注入。
    assert_eq!(out, "总结 {{#ghost.text#}}");
}

#[test]
fn connected_value_unwraps_port_named_field() {
    let input = json!({"inputs": {"agent_id": {"agent_id": "ag-1", "__matched_port": "agent_id"}}});
    assert_eq!(connected_value(&input, "agent_id"), Some(json!("ag-1")));
}

#[test]
fn connected_value_unwraps_assign_value_field() {
    let input = json!({"inputs": {"params": {"value": {"temperature": 0.5, "max_tokens": 256}, "__matched_port": "value"}}});
    assert_eq!(
        connected_value(&input, "params"),
        Some(json!({"temperature": 0.5, "max_tokens": 256}))
    );
}

#[test]
fn connected_value_null_means_unprovided() {
    let input = json!({"inputs": {"agent_id": {"agent_id": null, "__matched_port": "agent_id"}}});
    assert_eq!(connected_value(&input, "agent_id"), None);
}

#[test]
fn connected_value_direct_scalar_and_missing_port() {
    assert_eq!(
        connected_value(&json!({"inputs": {"agent_id": "ag-2"}}), "agent_id"),
        Some(json!("ag-2"))
    );
    assert_eq!(connected_value(&json!({"inputs": {}}), "agent_id"), None);
}

#[test]
fn as_string_list_parses_array_and_csv() {
    assert_eq!(
        as_string_list(json!(["WebSearch", "ReadFile"])),
        Some(vec!["WebSearch".to_string(), "ReadFile".to_string()])
    );
    assert_eq!(
        as_string_list(json!("a, b ,,c")),
        Some(vec!["a".to_string(), "b".to_string(), "c".to_string()])
    );
    assert_eq!(as_string_list(json!("")), None);
    assert_eq!(as_string_list(json!(42)), None);
}

#[test]
fn filter_prompt_inputs_drops_override_ports() {
    let input = json!({
        "inputs": {
            "start1": {"content": "hello", "__matched_port": "content"},
            "model_id": {"model_id": "m-1", "__matched_port": "model_id"}
        },
        "__meta": {"nodes": {}}
    });
    let filtered = filter_prompt_inputs(&input);
    let inputs = filtered["inputs"].as_object().unwrap();
    assert!(inputs.contains_key("start1"));
    assert!(!inputs.contains_key("model_id"));
}

#[test]
fn collect_pool_images_gathers_start_sys_images() {
    let pool = HashMap::from([
        (
            "start".to_string(),
            json!({
                "content": "描述图片",
                "photo": ["/tmp/a.png"],
                "__images": [{"name": "a.png", "path": "/tmp/a.png", "type": "image/png"}],
                "__matched_port": "content"
            }),
        ),
        (
            "llm".to_string(),
            json!({"text": "ok", "__matched_port": "text"}),
        ),
    ]);
    let images = collect_pool_images(&pool);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].name, "a.png");
    assert_eq!(images[0].path, "/tmp/a.png");
    assert_eq!(images[0].r#type, "image/png");
}

#[test]
fn collect_pool_images_empty_without_start_images() {
    let pool = HashMap::from([("llm".to_string(), json!({"text": "ok"}))]);
    assert!(collect_pool_images(&pool).is_empty());
}
