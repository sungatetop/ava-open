//! `salvage` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parses_qwen_function_block() {
    let text = r#"<function=WriteFile><parameter=path>hello.txt</parameter><parameter=content>hi</parameter></function>"#;
    let fm = FUNCTION_BLOCK_RE.captures(text).unwrap();
    assert_eq!(fm.name("name").unwrap().as_str(), "WriteFile");
    let body = fm.name("body").unwrap().as_str();
    let mut args = serde_json::Map::new();
    for pm in PARAM_BLOCK_RE.captures_iter(body) {
        let key = pm.name("key").unwrap().as_str().trim();
        args.insert(key.to_string(), coerce_param(pm.name("val").unwrap().as_str().to_string()));
    }
    assert_eq!(args.get("path").unwrap(), &serde_json::json!("hello.txt"));
    assert_eq!(args.get("content").unwrap(), &serde_json::json!("hi"));
}

#[test]
fn coerce_numeric_param() {
    assert_eq!(coerce_param("3".to_string()), serde_json::json!(3));
    assert_eq!(coerce_param("true".to_string()), serde_json::json!(true));
    assert_eq!(coerce_param("file content here".to_string()), serde_json::json!("file content here"));
}
