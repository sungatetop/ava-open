//! `settings` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn masked_sentinel_is_stable() {
    // 前后端契约：哨兵值变更会导致「未改动认证值」被误清/误写。
    assert_eq!(AUTH_MASKED, "__masked__");
    assert_eq!(TELEMETRY_AUTH_KEY, "telemetry:otlp");
}
