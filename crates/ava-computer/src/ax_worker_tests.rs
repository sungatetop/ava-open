//! `ax_worker` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖纯逻辑：子索引链去重键、AX↔CG 窗口标题匹配、快照过滤、语义动作 →
//! AX 计划映射、stale 文案。AX C API 交互部分（树遍历/属性读取/动作投递）
//! 依赖真实 macOS 环境与辅助功能权限，归入实机冒烟验证，不在单测覆盖范围。

use super::{
    action_plan, is_snapshot_worthy, match_hwnd, path_key, stale_message, AxPlan, ElementInfo,
    MENUBAR_PATH_SENTINEL, RefEntry,
};
use crate::app_discovery::AppWindow;

fn window(hwnd: isize, pid: u32, title: &str) -> AppWindow {
    AppWindow {
        hwnd,
        pid,
        title: title.to_string(),
        exe_path: None,
    }
}

fn element_info(name: &str, bbox: Option<[i32; 4]>, enabled: bool) -> ElementInfo {
    ElementInfo {
        control_type: "AXButton".to_string(),
        name: name.to_string(),
        automation_id: None,
        bbox,
        enabled,
    }
}

#[test]
fn path_key_of_root_is_empty_suffix() {
    assert_eq!(path_key(&[]), "path:");
}

#[test]
fn path_key_joins_indices_with_slash() {
    assert_eq!(path_key(&[0]), "path:0");
    assert_eq!(path_key(&[0, 1, 3]), "path:0/1/3");
}

#[test]
fn path_keys_differ_by_last_index() {
    assert_ne!(path_key(&[0, 1]), path_key(&[0, 2]));
}

#[test]
fn menubar_sentinel_isolates_seen_key_space_from_window_root() {
    use super::MENUBAR_PATH_SENTINEL;
    // 窗口根子树与菜单栏子树的 path 空间不得重叠（否则后者全部走 seen 短路）。
    assert_ne!(path_key(&[]), path_key(&[MENUBAR_PATH_SENTINEL]));
    assert_ne!(path_key(&[0]), path_key(&[MENUBAR_PATH_SENTINEL, 0]));
}

#[test]
fn match_hwnd_prefers_bidirectional_case_insensitive_contains() {
    let windows = vec![window(11, 100, "Untitled - Notepad")];
    // CG 标题包含 AX 标题。
    assert_eq!(match_hwnd(&windows, "notepad"), Some(11));
    // AX 标题包含 CG 标题（CG 侧省略号截断）。
    assert_eq!(match_hwnd(&windows, "untitled - notepad plus"), Some(11));
}

#[test]
fn match_hwnd_returns_none_for_empty_ax_title_or_no_hit() {
    let windows = vec![window(11, 100, "Untitled - Notepad")];
    assert_eq!(match_hwnd(&windows, ""), None);
    assert_eq!(match_hwnd(&windows, "Safari"), None);
}

#[test]
fn match_hwnd_skips_windows_with_empty_cg_title() {
    // 缺屏幕录制权限时 CG 标题为空，不得与任意非空 AX 标题误配。
    let windows = vec![window(11, 100, "")];
    assert_eq!(match_hwnd(&windows, "Some Window"), None);
}

#[test]
fn match_hwnd_returns_first_hit() {
    let windows = vec![window(21, 100, "Doc A"), window(22, 100, "Doc A - copy")];
    assert_eq!(match_hwnd(&windows, "Doc A"), Some(21));
}

#[test]
fn worthy_rejects_disabled_elements() {
    let info = element_info("btn", Some([0, 0, 10, 10]), false);
    assert!(!is_snapshot_worthy(&info));
}

#[test]
fn worthy_rejects_zero_size_bbox() {
    let info = element_info("btn", Some([0, 0, 0, 10]), true);
    assert!(!is_snapshot_worthy(&info));
    let info = element_info("btn", Some([0, 0, 10, 0]), true);
    assert!(!is_snapshot_worthy(&info));
}

#[test]
fn worthy_accepts_enabled_elements_with_bbox_or_none() {
    let info = element_info("btn", Some([0, 0, 10, 10]), true);
    assert!(is_snapshot_worthy(&info));
    // bbox 读取失败（AXValueGetValue 失效等）不作为过滤依据。
    let info = element_info("btn", None, true);
    assert!(is_snapshot_worthy(&info));
}

// ===== UiAction（M3）：动作计划映射与 stale 文案 =====

fn ref_entry() -> RefEntry {
    RefEntry {
        runtime_id: None,
        automation_id: None,
        path: Some(vec![MENUBAR_PATH_SENTINEL, 0, 1]),
        name: "Cut".to_string(),
        control_type: "AXMenuItem".to_string(),
        pid: 42,
        hwnd: None,
        window_title: String::new(),
        bbox: Some([10, 20, 80, 24]),
    }
}

#[test]
fn action_plan_press_family_maps_to_axpress() {
    assert_eq!(action_plan("click"), AxPlan::Action("AXPress"));
    assert_eq!(action_plan("toggle"), AxPlan::Action("AXPress"));
    assert_eq!(action_plan("expand"), AxPlan::Action("AXPress"));
}

#[test]
fn action_plan_setters_read_back() {
    assert_eq!(action_plan("set_value"), AxPlan::SetProperty("AXValue"));
    assert_eq!(action_plan("select"), AxPlan::SetProperty("AXSelected"));
    assert_eq!(action_plan("focus"), AxPlan::SetProperty("AXFocused"));
}

#[test]
fn action_plan_scroll_uses_mouse_fallback() {
    assert_eq!(action_plan("scroll"), AxPlan::MouseFallback);
}

#[test]
fn action_plan_collapse_is_unsupported_with_guidance() {
    let AxPlan::Unsupported(message) = action_plan("collapse") else {
        panic!("collapse should not map to a concrete AX plan");
    };
    assert!(message.contains("collapse has no AX counterpart"));
}

#[test]
fn action_plan_unknown_action_is_unsupported() {
    assert!(matches!(action_plan("drag"), AxPlan::Unsupported(_)));
}

#[test]
fn stale_message_mentions_path_and_name() {
    let message = stale_message(&ref_entry());
    assert!(message.contains("ref is stale"));
    // 菜单栏登记的 path 含哨兵，文案如实展示整链。
    assert!(message.contains("Name='Cut'"));
    assert!(message.contains("call UiSnapshot again"));
}

#[test]
fn stale_message_falls_back_when_path_missing() {
    let mut entry = ref_entry();
    entry.path = None;
    let message = stale_message(&entry);
    assert!(message.contains("path='-'"));
}
