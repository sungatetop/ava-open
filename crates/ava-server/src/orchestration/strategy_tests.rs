//! `strategy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

#[test]
fn placeholder_replaces() {
    let (out, replaced) = placeholder("Hello {{name}}!", &json!({"name": "Alice"}));
    assert_eq!(out, "Hello Alice!");
    assert!(replaced);
}

#[test]
fn implicit_injection_aggregates() {
    let input = json!({
        "inputs": {
            "n1": {"text": "结果A"},
            "n2": {"text": "结果B"}
        },
        "__meta": { "nodes": {
            "n1": {"label": "节点1"},
            "n2": {"label": "节点2"}
        }}
    });
    let (out, injected) = implicit_injection("总结一下", &input);
    assert!(injected);
    assert!(out.contains("总结一下"));
    assert!(out.contains("[来自 节点1 的汇报]"));
    assert!(out.contains("结果A"));
}

#[test]
fn processor_falls_back_to_auto_append() {
    let p = InputProcessor::new();
    let input = json!({"inputs": {"n1": {"text": "上游输出"}}});
    // 无 __meta（非隐式注入格式）、无占位符 → auto append。
    let out = p.process("处理以下内容", &input);
    assert!(out.contains("处理以下内容"));
    assert!(out.contains("上游输出"));
}

#[test]
fn processor_empty_prompt_uses_input() {
    let p = InputProcessor::new();
    let input = json!({"inputs": {"n1": "仅上游内容"}});
    let out = p.process("", &input);
    assert!(!out.is_empty());
}
