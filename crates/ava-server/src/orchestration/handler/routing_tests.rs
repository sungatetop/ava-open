//! `routing` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

#[test]
fn join_merges_inputs() {
    let out = join_output(json!({"inputs": {"a": 1, "b": 2}}));
    assert_eq!(out, json!({"a": 1, "b": 2}));
}
