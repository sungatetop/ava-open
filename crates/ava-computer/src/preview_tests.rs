//! preview 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// 长边缩放：小于上限不放大，原样返回。
#[test]
fn scaled_size_keeps_small_frame() {
    assert_eq!(scaled_size(360, 200, 720), (360, 200));
    assert_eq!(scaled_size(720, 405, 720), (720, 405));
}

/// 长边缩放：横长帧按宽收缩并等比取整（不低于 1px）。
#[test]
fn scaled_size_shrinks_wide_frame() {
    assert_eq!(scaled_size(1920, 1080, 720), (720, 405));
    assert_eq!(scaled_size(1921, 2, 720), (720, 1));
}

/// 长边缩放：竖长帧按高收缩并等比取整（不低于 1px）。
#[test]
fn scaled_size_shrinks_tall_frame() {
    assert_eq!(scaled_size(1080, 1920, 720), (405, 720));
    assert_eq!(scaled_size(2, 1921, 720), (1, 720));
}

/// 长边缩放：正方形帧直接落到上限。
#[test]
fn scaled_size_handles_square_frame() {
    assert_eq!(scaled_size(2160, 2160, 720), (720, 720));
}

/// 未知目标定位失败（Windows 下枚举不命中；非 Windows 平台本身不支持）。
#[test]
fn resolve_unknown_target_fails() {
    let error = resolve_window(Some("no-such-window-xyz-9"), None).expect_err("must fail");
    assert!(
        error.contains("only supported on Windows") || error.contains("no visible window matches")
    );
}

/// 无效句柄捕获在 Windows 上归类为终态 `Closed`；非 Windows 平台归类为
/// `Capture`（能力不可用）。
#[test]
fn capture_invalid_hwnd_fails() {
    let failure = capture_preview_frame(0).expect_err("must fail");
    match failure {
        FrameFailure::Closed => {}
        FrameFailure::Minimized => panic!("invalid hwnd must not be classified as minimized"),
        FrameFailure::Capture(message) => {
            assert!(message.contains("only supported on Windows"));
        }
    }
}
