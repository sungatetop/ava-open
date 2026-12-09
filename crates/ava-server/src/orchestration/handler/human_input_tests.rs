//! `human_input` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;

#[test]
fn sentinel_key_is_stable() {
    // journal/WS/前端契约键，不可改名。
    assert_eq!(AWAITING_INPUT_KEY, "__awaiting_input__");
}
