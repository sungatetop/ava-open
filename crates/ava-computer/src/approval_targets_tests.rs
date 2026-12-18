//! `approval_targets` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use super::{CuaApprovalTargets, CuaAskTarget};

#[cfg(any(windows, target_os = "macos"))]
use std::sync::Arc;

#[cfg(any(windows, target_os = "macos"))]
use crate::ui_state::{RefEntry, UiState};

/// 未绑定 ref 登记表的识别器（等价于无语义桌面能力的平台）。
fn targets() -> CuaApprovalTargets {
    CuaApprovalTargets::default()
}

#[test]
fn classify_ignores_non_computer_tools() {
    assert_eq!(targets().classify("Read", &json!({})), CuaAskTarget::None);
    assert_eq!(
        targets().classify("UiSnapshot", &json!({ "app_id": "notepad" })),
        CuaAskTarget::None
    );
}

#[test]
fn classify_computer_readonly_actions() {
    for action in ["screenshot", "wait", "cursor_position"] {
        assert_eq!(
            targets().classify("computer", &json!({ "action": action })),
            CuaAskTarget::ReadOnly,
            "{action} 应判为只读动作"
        );
    }
}

#[test]
fn classify_computer_keyboard_without_target_is_system_input() {
    assert_eq!(
        targets().classify(
            "computer",
            &json!({ "action": "left_click", "coordinate": [10, 20] })
        ),
        CuaAskTarget::SystemInput
    );
}

#[test]
fn classify_computer_unknown_action_is_none() {
    assert_eq!(
        targets().classify("computer", &json!({ "action": "teleport" })),
        CuaAskTarget::None
    );
    assert_eq!(targets().classify("computer", &json!({})), CuaAskTarget::None);
}

/// 构造一条只带 pid 的 ref 登记项（其余字段与身份反查无关）。
#[cfg(any(windows, target_os = "macos"))]
fn ref_entry_of(pid: u32) -> RefEntry {
    RefEntry {
        runtime_id: None,
        automation_id: None,
        path: None,
        name: "OK".into(),
        control_type: "Button".into(),
        pid,
        hwnd: None,
        window_title: String::new(),
        bbox: None,
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn classify_ui_action_resolves_ref_pid_identity() {
    let pid = std::process::id();
    let expected = crate::app_discovery::identity_of_pid(pid);
    assert_ne!(
        expected.app_key,
        crate::app_identity::UNKNOWN_APP_KEY,
        "本进程 exe 路径应可读取，否则用例前提不成立"
    );
    let state = Arc::new(UiState::new());
    let ref_id = state.register(ref_entry_of(pid));
    assert_eq!(
        CuaApprovalTargets::new(state).classify("UiAction", &json!({ "action": "click", "ref": ref_id })),
        CuaAskTarget::App(expected)
    );
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn classify_ui_action_without_resolvable_ref_is_unknown() {
    let targets = CuaApprovalTargets::new(Arc::new(UiState::new()));
    // ref 未登记（旧快照已失效）。
    assert_eq!(
        targets.classify("UiAction", &json!({ "action": "click", "ref": 999_999 })),
        CuaAskTarget::UnknownApp
    );
    // 完全没带 ref。
    assert_eq!(
        targets.classify("UiAction", &json!({ "action": "click" })),
        CuaAskTarget::UnknownApp
    );
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn classify_computer_unmatched_window_title_is_system_input() {
    let targets = CuaApprovalTargets::new(Arc::new(UiState::new()));
    assert_eq!(
        targets.classify(
            "computer",
            &json!({ "action": "type", "text": "hi", "window_title": "ava-no-such-window-9f3a" })
        ),
        CuaAskTarget::SystemInput
    );
}

#[test]
fn ask_target_kind_labels_are_stable() {
    assert_eq!(CuaAskTarget::None.kind(), "none");
    assert_eq!(CuaAskTarget::ReadOnly.kind(), "read_only");
    assert_eq!(CuaAskTarget::SystemInput.kind(), "system_input");
    assert_eq!(CuaAskTarget::UnknownApp.kind(), "unknown_app");
}
