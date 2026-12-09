//! `schema` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn detects_api_format() {
    assert!(is_api_format(
        &json!({"1": {"class_type": "SaveImage", "inputs": {}}})
    ));
    assert!(!is_api_format(&json!({"nodes": [], "links": []})));
    assert!(!is_api_format(&json!([1, 2])));
    // 跳过 prompt/extra_data/client_id 键。
    assert!(!is_api_format(
        &json!({"prompt": {"class_type": "x"}, "client_id": "c"})
    ));
}

#[test]
fn subgraph_uuid_shape() {
    assert!(is_subgraph_uuid(&json!(
        "f2fdebf6-dfaf-43b6-9eb2-7f70613cfdc1"
    )));
    assert!(!is_subgraph_uuid(&json!("KSampler")));
    assert!(!is_subgraph_uuid(&json!(
        "f2fdebf6-dfaf-43b6-9eb2-7f70613cfdc"
    )));
    assert!(!is_subgraph_uuid(&json!(36)));
    assert!(!is_subgraph_uuid(&json!("a-b-c-d-e")));
}

#[test]
fn widget_classification() {
    assert_eq!(
        is_widget_input(&json!(["INT", {"default": 0}])),
        (true, false)
    );
    assert_eq!(
        is_widget_input(&json!(["INT", {"forceInput": true}])),
        (false, false)
    );
    assert_eq!(
        is_widget_input(&json!(["INT", {"defaultInput": 1}])),
        (false, false)
    );
    assert_eq!(
        is_widget_input(&json!(["FLOAT,INT", {"widgetType": "FLOAT"}])),
        (true, false)
    );
    assert_eq!(is_widget_input(&json!([["a", "b"]])), (true, false));
    assert_eq!(is_widget_input(&json!(["*", {}])), (false, false));
    assert_eq!(is_widget_input(&json!(["", {}])), (false, false));
    assert_eq!(is_widget_input(&json!(["MODEL"])), (false, false));
    assert_eq!(
        is_widget_input(&json!(["COMFY_DYNAMICCOMBO_V3", {}])),
        (true, true)
    );
    assert_eq!(is_widget_input(&json!(["my_custom_type"])), (true, false));
    assert_eq!(is_widget_input(&json!([])), (false, false));
    assert_eq!(is_widget_input(&json!("INT")), (false, false));
    assert_eq!(is_widget_input(&json!(["AUDIO_UI"])), (true, false));
}

#[test]
fn python_is_upper_matches_semantics() {
    assert!(python_is_upper("MODEL"));
    assert!(python_is_upper("AUDIO_UI"));
    assert!(!python_is_upper("my_custom"));
    assert!(!python_is_upper("*"));
    assert!(!python_is_upper(""));
}

#[test]
fn schema_section_restores_declaration_order() {
    let schema = json!({
        "input": {
            "required": {
                "cfg": ["FLOAT", {"default": 1.0}],
                "seed": ["INT", {"default": 0}],
                "model": ["MODEL"],
                "steps": ["INT", {"default": 20}]
            },
            "optional": {}
        },
        "input_order": {"required": ["model", "seed", "steps", "cfg"]}
    });
    let names: Vec<&str> = schema_section(&schema, "required")
        .iter()
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(names, vec!["model", "seed", "steps", "cfg"]);
}

#[test]
fn schema_section_appends_uncovered_keys() {
    let schema = json!({
        "input": {"required": {"beta": ["INT"], "alpha": ["INT"]}},
        "input_order": {"required": ["alpha"]}
    });
    let names: Vec<&str> = schema_section(&schema, "required")
        .iter()
        .map(|(n, _)| *n)
        .collect();
    // input_order 未覆盖的 beta 退化为字母序追加。
    assert_eq!(names, vec!["alpha", "beta"]);
}

#[test]
fn dynamic_combo_subs_and_keys() {
    let spec = json!(["COMFY_DYNAMICCOMBO_V3", {"options": [
        {"key": "a", "inputs": {"required": {"x": ["INT"], "y": ["IMAGE"]}}},
        {"key": "b", "inputs": {"required": {"z": ["INT"]}}}
    ]}]);
    let subs = dynamic_combo_selected_subs("model", &spec, &json!("b"));
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].0, "model.z");
    assert!(dynamic_combo_selected_subs("model", &spec, &json!("zzz")).is_empty());
    assert_eq!(dynamic_combo_option_keys(&spec).len(), 2);
}

#[test]
fn extract_default_precedence() {
    assert_eq!(
        extract_default(&json!(["INT", {"default": 5}])).unwrap(),
        json!(5)
    );
    // default 键存在但为 null 亦采用。
    assert_eq!(
        extract_default(&json!(["STRING", {"default": null}])).unwrap(),
        Value::Null
    );
    assert_eq!(extract_default(&json!([["a", "b"]])).unwrap(), json!("a"));
    assert_eq!(
        extract_default(&json!(["COMBO", {"options": ["x", "y"]}])).unwrap(),
        json!("x")
    );
    assert!(extract_default(&json!(["MODEL"])).is_err());
    assert!(extract_default(&json!("INT")).is_err());
}

#[test]
fn combo_normalization_is_case_insensitive() {
    let mut inputs = serde_json::Map::new();
    inputs.insert("sampler".into(), json!("EULER"));
    let schema = json!({
        "input": {"required": {"sampler": [["euler", "res_multistep"]]}}
    });
    normalize_combo_values(Some(&schema), &mut inputs);
    assert_eq!(inputs["sampler"], json!("euler"));
}
