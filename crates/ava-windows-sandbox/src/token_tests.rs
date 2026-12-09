//! `token` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn world_sid_returns_bytes() {
    let sid = unsafe { world_sid() }.expect("world sid");
    assert!(!sid.is_empty());
    assert_eq!(sid[0], 1);
}
