//! `templates` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

#[test]
fn render_template_simple() {
    let ctx = json!({"input": {"user_id": 42, "name": "alice"}});
    assert_eq!(
        render_template("/users/{{input.user_id}}", &ctx),
        "/users/42"
    );
    assert_eq!(render_template("hello {{input.name}}", &ctx), "hello alice");
}

#[test]
fn render_template_missing_path_keeps_literal() {
    let ctx = json!({"input": {}});
    assert_eq!(
        render_template("/users/{{input.missing}}", &ctx),
        "/users/{{input.missing}}"
    );
}

#[test]
fn render_template_value_object() {
    let ctx = json!({"input": {"q": "hello"}});
    let body = json!({"query": "{{input.q}}", "limit": 10});
    let rendered = render_template_value(&body, &ctx);
    assert_eq!(rendered["query"], json!("hello"));
    assert_eq!(rendered["limit"], json!(10));
}
