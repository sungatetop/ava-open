//! `slug` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn accepts_simple_slugs() {
    assert_eq!(validate_slug("fix-auth-bug").unwrap(), "fix-auth-bug");
    assert_eq!(validate_slug("add_dark_mode").unwrap(), "add_dark_mode");
    assert_eq!(validate_slug("v1.2.3").unwrap(), "v1.2.3");
}

#[test]
fn flattens_slashes() {
    assert_eq!(validate_slug("user/feature").unwrap(), "user+feature");
    assert_eq!(validate_slug("a/b/c").unwrap(), "a+b+c");
}

#[test]
fn rejects_empty() {
    assert!(validate_slug("").is_err());
    assert!(validate_slug("a//b").is_err());
}

#[test]
fn rejects_path_traversal() {
    assert!(validate_slug("..").is_err());
    assert!(validate_slug("../etc").is_err());
    assert!(validate_slug("a/../b").is_err());
    assert!(validate_slug(".").is_err());
}

#[test]
fn rejects_invalid_chars() {
    assert!(validate_slug("has space").is_err());
    assert!(validate_slug("has$dollar").is_err());
    assert!(validate_slug("has\\slash").is_err());
    assert!(validate_slug("has:colon").is_err());
}

#[test]
fn rejects_too_long() {
    let long = "a".repeat(65);
    assert!(validate_slug(&long).is_err());
    let ok = "a".repeat(64);
    assert!(validate_slug(&ok).is_ok());
}
