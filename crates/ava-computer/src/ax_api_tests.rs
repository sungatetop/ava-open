//! `ax_api` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖纯逻辑：`compact_rows` 的行间 padding 去除与异常回退、`cg_rect_null`
//! 常量契约。AX/CG C API 交互部分依赖真实 macOS 环境与屏幕录制权限，
//! 归入实机冒烟验证，不在单测覆盖范围。

use super::{cg_rect_null, compact_rows};

#[test]
fn compact_rows_strips_row_padding() {
    // width=2（行长 8 字节），bytes_per_row=12 → 每行尾 4 字节 padding。
    let pixels: Vec<u8> = (0..3)
        .flat_map(|row| {
            let mut line: Vec<u8> = (0..8).map(|i| (row * 16 + i) as u8).collect();
            line.extend([0xEE, 0xEE, 0xEE, 0xEE]);
            line
        })
        .collect();
    let compact = compact_rows(&pixels, 12, 2, 3);
    assert_eq!(compact.len(), 3 * 8);
    for row in 0..3 {
        assert_eq!(
            &compact[row * 8..(row + 1) * 8],
            &(0..8).map(|i| (row * 16 + i) as u8).collect::<Vec<u8>>()
        );
    }
}

#[test]
fn compact_rows_keeps_unpadded_rows_intact() {
    // bytes_per_row 恰等于行长：无 padding，原样拷贝。
    let pixels: Vec<u8> = (0..32).map(|i| i as u8).collect();
    assert_eq!(compact_rows(&pixels, 16, 4, 2), pixels);
}

#[test]
fn compact_rows_falls_back_when_stride_too_small() {
    // 异常 stride（小于行长）：退回整体截断而非 panic。
    let pixels: Vec<u8> = (0..40).map(|i| i as u8).collect();
    let compact = compact_rows(&pixels, 4, 4, 2);
    assert_eq!(compact.len(), 2 * 16);
    assert_eq!(compact, pixels[..32].to_vec());
}

#[test]
fn cg_rect_null_matches_core_graphics_contract() {
    let rect = cg_rect_null();
    assert_eq!(rect.origin, [f64::INFINITY, f64::INFINITY]);
    assert_eq!(rect.size, [0.0, 0.0]);
}
