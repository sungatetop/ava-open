//! `trust` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

#[test]
#[serial]
fn trust_store_roundtrip() {
    let dir = std::env::temp_dir().join(format!("ava-trust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let ws = std::env::temp_dir().join("some-workspace");
    let mut store = WorkspaceTrustStore::new(&dir).unwrap();
    assert!(!store.is_trusted(&ws));
    store.trust(&ws).unwrap();
    let reloaded = WorkspaceTrustStore::new(&dir).unwrap();
    assert!(reloaded.is_trusted(&ws));
    let _ = fs::remove_dir_all(&dir);
}
