//! `files` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::truncate_at_char_boundary;

#[test]
fn truncates_at_char_boundary_for_multibyte_text() {
    // 回归用例：'替' 位于字节 498..501，字节 500 截断曾直接 panic
    // （files.rs:103，导致会话 run unwind、忙碌态泄漏）。
    let line = format!("{}替代品继续", "x".repeat(498));
    assert_eq!(line.len(), 498 + 15);
    let cut = truncate_at_char_boundary(&line, 500);
    // 500 落在 '替' 内部 → 回退到 498 字节（'替' 整体排除，而非切半）。
    assert_eq!(cut, "x".repeat(498));
}

#[test]
fn short_and_ascii_text_unaffected() {
    assert_eq!(truncate_at_char_boundary("abc", 500), "abc");
    assert_eq!(truncate_at_char_boundary(&"a".repeat(600), 500).len(), 500);
    assert_eq!(truncate_at_char_boundary("", 500), "");
}
