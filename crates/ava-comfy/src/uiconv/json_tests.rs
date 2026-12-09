//! `json` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn scalar_key_matches_python_str() {
    assert_eq!(scalar_key(&json!(1)), "1");
    assert_eq!(scalar_key(&json!(1.0)), "1.0");
    assert_eq!(scalar_key(&json!(1.5)), "1.5");
    assert_eq!(scalar_key(&json!("abc")), "abc");
    assert_eq!(scalar_key(&Value::Null), "None");
    assert_eq!(scalar_key(&json!(true)), "True");
    assert_eq!(scalar_key(&json!(false)), "False");
}

#[test]
fn truthiness_matches_python() {
    assert!(!truthy(&Value::Null));
    assert!(!truthy(&json!(false)));
    assert!(!truthy(&json!(0)));
    assert!(!truthy(&json!(0.0)));
    assert!(!truthy(&json!("")));
    assert!(!truthy(&json!([])));
    assert!(truthy(&json!(1)));
    assert!(truthy(&json!("x")));
    assert!(truthy(&json!([0])));
}

#[test]
fn loose_comparison_allows_int_float() {
    assert!(values_eq_loose(&json!(1), &json!(1.0)));
    assert!(!values_eq_loose(&json!(1), &json!(2)));
    assert!(values_eq_loose(&json!("a"), &json!("a")));
    assert!(!values_eq_loose(&json!("1"), &json!(1)));
}

#[test]
fn mode_is_tolerates_float_and_missing() {
    assert!(mode_is(Some(&json!(2)), 2));
    assert!(mode_is(Some(&json!(2.0)), 2));
    assert!(!mode_is(Some(&json!(0)), 4));
    assert!(!mode_is(None, 0));
}

#[test]
fn id_key_defaults_to_none_string() {
    assert_eq!(id_key(&json!({"id": 57})), "57");
    assert_eq!(id_key(&json!({"id": "57:8"})), "57:8");
    assert_eq!(id_key(&json!({})), "None");
}
