//! `browser_install` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

#[test]
#[serial]
fn detect_browsers_returns_both_supported() {
    let browsers = detect_browsers();
    assert_eq!(browsers.len(), 2);
    assert_eq!(browsers[0].id, "chrome");
    assert_eq!(browsers[1].id, "edge");
    // detected 与 exe 一致
    for b in &browsers {
        assert_eq!(b.detected, b.exe.is_some());
    }
}

#[test]
#[serial]
fn install_package_copies_and_is_idempotent() {
    let root = std::env::temp_dir().join(format!("ava_browser_install_{}", std::process::id()));
    let src = root.join("src_ext");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("manifest.json"), r#"{"version":"1.2.3"}"#).unwrap();
    std::fs::write(src.join("bg.js"), "x").unwrap();
    let data_dir = root.join("data");

    let r1 = install_extension_package(&src, &data_dir).unwrap();
    assert_eq!(r1.version, "1.2.3");
    assert!(r1.updated);
    assert!(data_dir
        .join("browser-extension/ava_chrome_extension/bg.js")
        .is_file());

    // 同版本幂等
    let r2 = install_extension_package(&src, &data_dir).unwrap();
    assert!(!r2.updated);

    // 版本变化 → 替换
    std::fs::write(src.join("manifest.json"), r#"{"version":"1.3.0"}"#).unwrap();
    let r3 = install_extension_package(&src, &data_dir).unwrap();
    assert!(r3.updated);
    assert_eq!(r3.version, "1.3.0");

    std::fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn install_package_missing_source_errors() {
    let root = std::env::temp_dir().join(format!(
        "ava_browser_install_missing_{}",
        std::process::id()
    ));
    let err = install_extension_package(&root.join("nope"), &root).unwrap_err();
    assert!(err.contains("扩展资源缺失"));
    std::fs::remove_dir_all(&root).ok();
}
