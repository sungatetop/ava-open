//! `window_capture` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn rect_size_accepts_positive_area() {
    // 常规窗口矩形（含多显示器负坐标）都能算出物理像素尺寸。
    assert_eq!(rect_size(0, 0, 800, 600), Some((800, 600)));
    assert_eq!(rect_size(-1920, 100, -1120, 700), Some((800, 600)));
}

#[test]
fn rect_size_rejects_degenerate_windows() {
    // 最小化/零尺寸窗口不可截图，交给调用方给出可读错误。
    assert_eq!(rect_size(10, 10, 10, 500), None);
    assert_eq!(rect_size(10, 10, 500, 10), None);
    assert_eq!(rect_size(0, 0, 0, 0), None);
}

#[test]
fn bgra_to_rgba_swaps_channels_and_fills_alpha() {
    // GDI 的 32 位 DIB 只写 BGR、alpha 恒 0；转换后须为不透明 RGBA。
    let mut pixels = vec![
        0x10, 0x20, 0x30, 0x00, // BGRA -> RGBA
        0xFF, 0x00, 0x00, 0x00,
    ];
    bgra_to_rgba(&mut pixels);
    assert_eq!(pixels, vec![0x30, 0x20, 0x10, 0xFF, 0x00, 0x00, 0xFF, 0xFF]);
}

#[test]
fn bgra_to_rgba_ignores_trailing_partial_pixel() {
    // 长度非 4 的整数倍时只处理完整像素，不越界。
    let mut pixels = vec![0x01, 0x02, 0x03, 0x00, 0xAA];
    bgra_to_rgba(&mut pixels);
    assert_eq!(pixels, vec![0x03, 0x02, 0x01, 0xFF, 0xAA]);
}

#[test]
fn empty_handle_reports_actionable_error() {
    // 句柄为 0 直接报错（`WindowFrame` 像素体积大，不派生 Debug，故手动取错误）。
    let err = match capture_window(0) {
        Ok(_) => panic!("expected an error for an empty window handle"),
        Err(err) => err,
    };
    assert!(err.contains("empty window handle") || err.contains("only supported on Windows"));
}
