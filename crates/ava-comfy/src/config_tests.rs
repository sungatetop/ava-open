//! `config` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn new_trims_trailing_slash() {
    let cfg = ComfyConfig::new("http://127.0.0.1:8188/");
    assert_eq!(cfg.base_url, "http://127.0.0.1:8188");
}

#[test]
fn builder_sets_token_and_polling() {
    let cfg = ComfyConfig::new("http://example:8188")
        .with_token("sk-test")
        .with_poll_interval(Duration::from_millis(200))
        .with_execution_timeout(Duration::from_secs(30));
    assert_eq!(cfg.token.as_deref(), Some("sk-test"));
    assert_eq!(cfg.poll_interval, Duration::from_millis(200));
    assert_eq!(cfg.execution_timeout, Duration::from_secs(30));
}
