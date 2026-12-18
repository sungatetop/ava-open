//! `background_input` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 ADR-008 验证清单的纯逻辑部分（Win32 采集与判定解耦）：
//! 路由选择矩阵 / UWP 预检不降级 / 最小化不自动还原 / DPI 可诊断错误 /
//! 窗口级让路判定与等待 / 坐标换算与客户区校验 / 鼠标消息序列展开。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::json;

use crate::computer_tool::SYSTEM_INPUT_ACTIONS;

use super::*;

// ---------- 路由选择（D1） ----------

#[test]
fn backgroundable_set_matches_system_input_actions() {
    for action in SYSTEM_INPUT_ACTIONS {
        assert!(backgroundable(action), "{action} should be backgroundable");
    }
    // 只读观测类不进后台路由（cursor_position 读的是系统光标，与目标窗口无关）。
    assert!(!backgroundable("screenshot"));
    assert!(!backgroundable("wait"));
    assert!(!backgroundable("cursor_position"));
}

// ---------- 预检矩阵（D4/D12） ----------

#[test]
fn precheck_rejects_uwp_host_without_fallback() {
    let facts = TargetFacts {
        process_name: Some("applicationframehost.exe".into()),
        minimized: false,
        dpi_error: None,
    };
    let error = precheck(&facts).expect_err("uwp host");
    assert!(error.contains("BACKGROUND_INPUT_UNSUPPORTED"));
    assert!(error.contains("core window"));
    assert!(error.contains("UiSnapshot/UiAction"), "给出语义通道指引");
}

#[test]
fn precheck_reports_minimized_without_auto_restore() {
    let facts = TargetFacts {
        process_name: Some("notepad.exe".into()),
        minimized: true,
        dpi_error: None,
    };
    let error = precheck(&facts).expect_err("minimized");
    assert!(error.contains("TARGET_WINDOW_MINIMIZED"));
    assert!(
        error.contains("never restores windows automatically"),
        "明确承诺不自动还原（D12）"
    );
}

#[test]
fn precheck_surfaces_dpi_error_as_diagnosable_failure() {
    let facts = TargetFacts {
        process_name: Some("legacy.exe".into()),
        minimized: false,
        dpi_error: Some(
            "the target window is not per-monitor DPI aware and its monitor effective DPI is \
             144 (150% scaling)"
                .into(),
        ),
    };
    let error = precheck(&facts).expect_err("dpi virtualization");
    assert!(error.contains("BACKGROUND_INPUT_UNSUPPORTED_DPI"));
    assert!(error.contains("150% scaling"));
    assert!(error.contains("UiSnapshot/UiAction"));
}

#[test]
fn precheck_allows_plain_windows_process() {
    let facts = TargetFacts {
        process_name: Some("notepad.exe".into()),
        minimized: false,
        dpi_error: None,
    };
    assert_eq!(precheck(&facts), Ok(()));
}

#[test]
fn precheck_ignores_unknown_process_fail_open() {
    let facts = TargetFacts {
        process_name: None,
        minimized: false,
        dpi_error: None,
    };
    assert_eq!(precheck(&facts), Ok(()));
}

#[test]
fn precheck_checks_uwp_before_minimized() {
    let facts = TargetFacts {
        process_name: Some("applicationframehost.exe".into()),
        minimized: true,
        dpi_error: None,
    };
    let error = precheck(&facts).expect_err("uwp takes precedence");
    assert!(
        error.contains("BACKGROUND_INPUT_UNSUPPORTED"),
        "UWP 判定优先：最小化的 UWP 也走不降级拒绝（D4）"
    );
}

// ---------- 窗口级让路（D5） ----------

#[test]
fn yield_step_passes_when_target_not_foreground() {
    assert!(yield_step(false, Some(0), 800), "用户在别处输入，不冲突");
    assert!(yield_step(false, None, 800));
}

#[test]
fn yield_step_waits_only_while_foreground_and_active() {
    assert!(!yield_step(true, Some(799), 800));
    assert!(yield_step(true, Some(800), 800));
    assert!(yield_step(true, Some(5000), 800));
    assert!(yield_step(true, None, 800), "探测失败 fail-open");
}

#[tokio::test]
async fn wait_target_quiet_passes_when_target_not_foreground() {
    let probe: IdleProbe = Arc::new(|| Some(0)); // 用户持续活跃
    wait_target_quiet(
        || false,
        probe,
        YieldTimings {
            quiet_ms: 800,
            max_wait_ms: 50,
            poll_ms: 5,
        },
    )
    .await
    .expect("目标不在前台 → 立即派发");
}

#[tokio::test]
async fn wait_target_quiet_times_out_when_foreground_and_active() {
    let probe: IdleProbe = Arc::new(|| Some(0));
    let error = wait_target_quiet(
        || true,
        probe,
        YieldTimings {
            quiet_ms: 800,
            max_wait_ms: 60,
            poll_ms: 5,
        },
    )
    .await
    .expect_err("前台 + 持续活跃");
    assert!(error.starts_with("USER_ACTIVE"));
    assert!(error.contains("background input was deferred"));
}

#[tokio::test]
async fn wait_target_quiet_passes_once_user_goes_quiet() {
    let start = std::time::Instant::now();
    let probe: IdleProbe = Arc::new(move || Some(start.elapsed().as_millis() as u64));
    wait_target_quiet(
        || true,
        probe,
        YieldTimings {
            quiet_ms: 10,
            max_wait_ms: 500,
            poll_ms: 5,
        },
    )
    .await
    .expect("用户停手后放行");
    assert!(start.elapsed().as_millis() >= 5, "确实等待过至少一轮");
}

#[tokio::test]
async fn wait_target_quiet_passes_once_user_switches_away() {
    let checks = Arc::new(AtomicUsize::new(0));
    let probe: IdleProbe = Arc::new(|| Some(0)); // 一直活跃
    let foreground = {
        let checks = Arc::clone(&checks);
        move || checks.fetch_add(1, Ordering::Relaxed) == 0 // 首轮前台，之后切走
    };
    wait_target_quiet(
        foreground,
        probe,
        YieldTimings {
            quiet_ms: 800,
            max_wait_ms: 5000,
            poll_ms: 5,
        },
    )
    .await
    .expect("用户切离目标窗口后放行");
    assert_eq!(checks.load(Ordering::Relaxed), 2, "每轮重新检查前台状态");
}

// ---------- 坐标换算与校验（D2） ----------

#[test]
fn parse_coordinate_reads_xy_pair() {
    let arguments = json!({ "coordinate": [123, 45] });
    assert_eq!(parse_coordinate(&arguments).expect("ok"), (123, 45));
}

#[test]
fn parse_coordinate_requires_coordinate_for_mouse_actions() {
    let error = parse_coordinate(&json!({})).expect_err("missing");
    assert!(error.contains("coordinate is required"));
}

#[test]
fn parse_coordinate_rejects_malformed_pairs() {
    assert!(parse_coordinate(&json!({ "coordinate": [1] })).is_err());
    assert!(parse_coordinate(&json!({ "coordinate": [1, 2, 3] })).is_err());
    assert!(parse_coordinate(&json!({ "coordinate": ["a", 2] })).is_err());
    assert!(parse_coordinate(&json!({ "coordinate": [1.5, 2] })).is_err());
    assert!(parse_coordinate(&json!({ "coordinate": [i64::MAX, 0] })).is_err());
}

#[test]
fn client_point_subtracts_client_offset_without_scaling() {
    // 窗口 1280x800（含标题栏 31px + 边框 8px，客户区 1264x761）：
    // 坐标即窗口截图的物理像素，换算只做平移、不做任何缩放。
    let client = client_point((100, 200), (8, 31), (1264, 761)).expect("inside client");
    assert_eq!(client, (92, 169));
}

#[test]
fn client_point_rejects_title_bar_and_out_of_bounds() {
    // y < offset.y → 标题栏区域（客户区外），给出语义通道/系统路径指引。
    let error = client_point((400, 20), (8, 31), (1264, 761)).expect_err("title bar");
    assert!(error.contains("outside the target window's client area"));
    assert!(error.contains("UiAction"));

    // 越界以「客户区相对值」判定：x=1280 → 客户区 x=1272 ≥ 1264。
    assert!(client_point((1280, 400), (8, 31), (1264, 761)).is_err(), "x 越界");
    assert!(client_point((100, 800), (8, 31), (1264, 761)).is_err(), "y 越界");
    assert!(client_point((100, 200), (8, 31), (0, 0)).is_err(), "无客户区");
}

#[test]
fn client_point_same_physical_pixels_for_1x_and_2x_screenshots() {
    // 物理口径与截图缩放倍率无关：同一窗口物理坐标在 2x 放大截图与 1x 截图下
    // 都对应同一客户区点（换算层不做 2x 处理，ADR-008 D2）。
    assert_eq!(client_point((50, 60), (0, 0), (100, 100)), Ok((50, 60)));
    assert_eq!(client_point((50, 60), (0, 0), (400, 400)), Ok((50, 60)));
}

// ---------- 鼠标消息展开 ----------

#[test]
#[cfg(windows)]
fn build_mouse_click_messages_translate_window_to_client_coords() {
    let arguments = json!({ "coordinate": [100, 200] });
    let (messages, note) = build_mouse_messages(
        "left_click",
        &arguments,
        (8, 31),
        (100, 100),
        (1264, 761),
    )
    .expect("ok");
    assert!(note.is_none());
    assert_eq!(messages.len(), 3);
    for message in &messages {
        assert_eq!(message.lparam, protocol::pack_lparam_client(92, 169));
    }
    assert_eq!(messages[1].message, protocol::WM_LBUTTONDOWN);
}

#[test]
#[cfg(windows)]
fn build_mouse_scroll_uses_screen_coordinates_in_lparam() {
    let arguments = json!({ "coordinate": [58, 131], "direction": "down", "amount": 2 });
    let (messages, _) = build_mouse_messages(
        "scroll",
        &arguments,
        (8, 31),
        (1000, 500),
        (1264, 761),
    )
    .expect("ok");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message, protocol::WM_MOUSEWHEEL);
    assert_eq!(messages[0].wparam, protocol::pack_wheel_wparam(-240));
    // screen = 客户区原点屏幕坐标 (1000,500) + 客户点 (50,100) = (1050, 600)。
    assert_eq!(messages[0].lparam, protocol::pack_lparam_client(1050, 600));
}

#[test]
#[cfg(windows)]
fn build_mouse_drag_carries_no_start_point_note() {
    let arguments = json!({ "coordinate": [100, 100] });
    let (_, note) = build_mouse_messages(
        "left_click_drag",
        &arguments,
        (0, 0),
        (0, 0),
        (1264, 761),
    )
    .expect("ok");
    assert!(
        note.expect("drag note").contains("no independent start point"),
        "说明后台拖拽无独立起点，真实拖拽拆两次点击或走系统路径"
    );
}

#[test]
#[cfg(windows)]
fn build_mouse_click_rejects_title_bar_coordinates() {
    let arguments = json!({ "coordinate": [400, 20] });
    let error = build_mouse_messages(
        "left_click",
        &arguments,
        (8, 31),
        (100, 100),
        (1264, 761),
    )
    .expect_err("title bar");
    assert!(error.contains("outside the target window's client area"));
    assert!(error.contains("UiAction"));
}

#[test]
#[cfg(windows)]
fn build_mouse_scroll_requires_direction() {
    let arguments = json!({ "coordinate": [58, 131] });
    let error = build_mouse_messages(
        "scroll",
        &arguments,
        (0, 0),
        (0, 0),
        (1264, 761),
    )
    .expect_err("missing direction");
    assert!(error.contains("direction is required"));
}

#[test]
#[cfg(windows)]
fn build_mouse_move_is_single_message() {
    let arguments = json!({ "coordinate": [10, 10] });
    let (messages, note) = build_mouse_messages(
        "mouse_move",
        &arguments,
        (0, 0),
        (0, 0),
        (1264, 761),
    )
    .expect("ok");
    assert!(note.is_none());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message, protocol::WM_MOUSEMOVE);
}
