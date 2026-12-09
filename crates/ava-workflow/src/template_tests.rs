//! `template` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

fn outputs() -> serde_json::Map<String, Value> {
    serde_json::from_value(json!({
        "args": {"q": "rust"},
        "a": {"field": "value", "list": [1, 2]},
    }))
    .unwrap()
}

#[test]
fn renders_strings_arrays_and_json_values() {
    let extra = BTreeMap::from([("prev".to_string(), json!({"done": true}))]);
    let rendered = render("q={{args.q}} a={{a}} list1={{a.list.1}} prev={{prev}}", &outputs(), &extra, "s")
        .unwrap();
    assert_eq!(rendered, "q=rust a={\"field\":\"value\",\"list\":[1,2]} list1=2 prev={\"done\":true}");
}

#[test]
fn extra_bindings_shadow_outputs() {
    let extra = BTreeMap::from([("a".to_string(), json!("shadow"))]);
    let rendered = render("{{a}}", &outputs(), &extra, "s").unwrap();
    assert_eq!(rendered, "shadow");
}

#[test]
fn missing_binding_is_an_error() {
    let err = render("{{nope}}", &outputs(), &BTreeMap::new(), "s").unwrap_err();
    assert!(matches!(err, WorkflowError::Template { step, .. } if step == "s"));
}

#[test]
fn unclosed_placeholder_is_an_error() {
    let err = render("{{args.q", &outputs(), &BTreeMap::new(), "s").unwrap_err();
    assert!(matches!(err, WorkflowError::Template { .. }));
}

#[test]
fn navigating_into_scalar_is_an_error() {
    let err = render("{{args.q.x}}", &outputs(), &BTreeMap::new(), "s").unwrap_err();
    assert!(matches!(err, WorkflowError::Template { .. }));
}
