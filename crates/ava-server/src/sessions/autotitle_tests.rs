//! `autotitle` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;

#[test]
fn title_from_truncates_and_normalizes() {
    assert_eq!(
        title_from("  你好\n 世界  ", 20).as_deref(),
        Some("你好 世界")
    );
    assert_eq!(title_from("", 20), None);
    assert_eq!(title_from("   ", 20), None);
}

#[test]
fn title_from_caps_length() {
    let long = "a".repeat(100);
    let t = title_from(&long, 20).unwrap();
    assert_eq!(t.chars().count(), 21); // 20 + 省略号
    assert!(t.ends_with('…'));
}

#[test]
fn needs_title_only_covers_placeholder_states() {
    assert!(needs_title(""));
    assert!(needs_title(PLACEHOLDER_TITLE));
    // 显式标题（HTTP create 的 title / worker 派发摘要 / 用户 rename）不参与
    // 自动命名，避免被首条消息生成的标题覆盖。
    assert!(!needs_title("重构支付模块"));
    assert!(!needs_title("调研 Rust 异步运行时"));
}
