//! `prompt_vars` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{PromptVarError, Vars, interpolate};

/// 注册两个变量的基础注册表。
fn sample_vars() -> Vars {
    let mut vars = Vars::new();
    vars.set("cwd", "/workspace").unwrap();
    vars.set("model", "m1").unwrap();
    vars
}

#[test]
fn set_rejects_invalid_names() {
    for bad in ["Bad", "1x", "a-b", "a b", "", "Å"] {
        let err = Vars::new().set(bad, "v").unwrap_err();
        assert_eq!(err, PromptVarError::InvalidName(bad.to_string()));
        assert!(err.to_string().contains("must match"));
    }
}

#[test]
fn set_rejects_duplicate_registration() {
    let mut vars = sample_vars();
    let err = vars.set("cwd", "/other").unwrap_err();
    assert_eq!(err, PromptVarError::Duplicate("cwd".to_string()));
}

#[test]
fn interpolate_substitutes_registered_vars() {
    let out = interpolate("dir={{cwd}} model={{model}}", &sample_vars()).unwrap();
    assert_eq!(out, "dir=/workspace model=m1");
}

#[test]
fn interpolate_adjacent_groups_and_repeat() {
    let out = interpolate("{{cwd}}{{model}}/{{cwd}}", &sample_vars()).unwrap();
    assert_eq!(out, "/workspacem1//workspace");
}

#[test]
fn interpolate_errors_on_unknown_var_listing_known() {
    let err = interpolate("x={{nope}}", &sample_vars()).unwrap_err();
    assert_eq!(
        err,
        PromptVarError::Unknown {
            name: "nope".into(),
            known: vec!["cwd".into(), "model".into()],
        }
    );
    assert!(err.to_string().contains("registered variables: cwd, model"));
}

#[test]
fn interpolate_errors_on_malformed_groups() {
    // 组内含花括号：`{{` 与后方 `}}` 不构成完整简单组。
    let err = interpolate("a {{x{y}} b", &sample_vars()).unwrap_err();
    assert!(matches!(err, PromptVarError::Malformed { .. }));
    assert!(err.to_string().contains("malformed prompt variable reference"));
    // 空名走畸形路径。
    let err = interpolate("a {{}} b", &sample_vars()).unwrap_err();
    assert!(matches!(err, PromptVarError::Malformed { .. }));
    // 名字非法走畸形路径。
    let err = interpolate("a {{Bad Name}} b", &sample_vars()).unwrap_err();
    assert!(matches!(err, PromptVarError::Malformed { .. }));
}

#[test]
fn interpolate_treats_lone_open_braces_as_literal() {
    // 后方无任何 `}}`：孤立 `{{` 是字面量，不报错。
    let out = interpolate("json {{ example", &sample_vars()).unwrap();
    assert_eq!(out, "json {{ example");
}

#[test]
fn interpolate_does_not_rescan_values() {
    let mut vars = sample_vars();
    vars.set("payload", "{{cwd}} and {{nope}}").unwrap();
    let out = interpolate("got: {{payload}}", &vars).unwrap();
    assert_eq!(out, "got: {{cwd}} and {{nope}}");
}
