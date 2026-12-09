//! `acl` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn deny_write_mask_is_nonzero() {
    assert_ne!(deny_write_mask(), 0);
}

#[test]
fn deny_read_mask_is_nonzero() {
    assert_ne!(deny_read_mask(), 0);
}
