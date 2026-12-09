//! `pdf` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn truncate_keeps_short_input() {
    assert_eq!(truncate("hello", 100), "hello");
}

#[test]
fn truncate_cuts_long_input() {
    let s = "x".repeat(1000);
    let out = truncate(&s, 500);
    // 保留 500 字符 + "\n…[已截断]" 后缀。
    assert_eq!(out.chars().count(), 500 + "\n…[已截断]".chars().count());
    assert!(out.ends_with("[已截断]"));
}

#[test]
fn pdf_type_str_maps_all_variants() {
    use pdf_inspector::PdfType::*;
    assert_eq!(pdf_type_str(TextBased), "text_based");
    assert_eq!(pdf_type_str(Scanned), "scanned");
    assert_eq!(pdf_type_str(ImageBased), "image_based");
    assert_eq!(pdf_type_str(Mixed), "mixed");
}

#[test]
fn resolve_abs_accepts_absolute() {
    let p = resolve_abs("C:\\tmp\\a.pdf").unwrap();
    assert!(p.is_absolute());
}

#[test]
fn resolve_abs_rejects_relative() {
    assert!(resolve_abs("relative/a.pdf").is_err());
}
