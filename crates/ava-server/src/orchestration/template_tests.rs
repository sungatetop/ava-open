//! `template` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

fn pool() -> HashMap<String, Value> {
    HashMap::from([
        (
            "agent_1".to_string(),
            json!({"text": "结果A", "usage": {"total_tokens": 100}, "__matched_port": "text"}),
        ),
        (
            "start".to_string(),
            json!({"content": "你好", "__matched_port": "content"}),
        ),
        ("obj".to_string(), json!({"a": {"b": [1, 2]}})),
    ])
}

#[test]
fn render_replaces_variable() {
    let out = render_graph_template("上游说：{{#agent_1.text#}}", &pool());
    assert_eq!(out, "上游说：结果A");
}

#[test]
fn render_missing_keeps_literal() {
    let template = "x {{#agent_1.missing#}} {{#ghost.text#}}";
    assert_eq!(render_graph_template(template, &pool()), template);
}

#[test]
fn render_nested_object_field() {
    assert_eq!(
        render_graph_template("{{#agent_1.usage.total_tokens#}}", &pool()),
        "100"
    );
    assert_eq!(render_graph_template("{{#obj.a.b#}}", &pool()), "[1,2]");
}

#[test]
fn render_resolves_declared_structured_field() {
    // 下游/End 节点模板可引用声明结构化输出（structured 链式下钻）。
    let pool = HashMap::from([(
        "agent_1".to_string(),
        json!({
            "text": "raw",
            "structured": {"title": "标题", "tags": ["a", "b"]}
        }),
    )]);
    assert_eq!(
        render_graph_template("结果：{{#agent_1.structured.title#}}", &pool),
        "结果：标题"
    );
    assert_eq!(
        render_graph_template("{{#agent_1.structured.tags#}}", &pool),
        r#"["a","b"]"#
    );
}

#[test]
fn render_multiple_and_plain_text() {
    let out = render_graph_template(
        "问：{{#start.content#}} 答：{{#agent_1.text#}} 无引用 {{x}}",
        &pool(),
    );
    assert_eq!(out, "问：你好 答：结果A 无引用 {{x}}");
}

#[test]
fn named_placeholders_replaced() {
    let values = HashMap::from([("ctx".to_string(), "召回内容".to_string())]);
    let out = replace_named_placeholders("基于 {{ctx}} 回答", &values);
    assert_eq!(out, "基于 召回内容 回答");
}

#[test]
fn named_placeholders_missing_kept() {
    let out = replace_named_placeholders("基于 {{ctx}}", &HashMap::new());
    assert_eq!(out, "基于 {{ctx}}");
}

#[test]
fn graph_ref_detection() {
    assert!(has_graph_refs("{{#a.text#}}"));
    assert!(!has_graph_refs("{{a.text}}"));
}
