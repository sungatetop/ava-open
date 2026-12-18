//! `ui_state` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn serialize_row_full_format() {
    let row = serialize_row(
        1,
        7,
        "Button",
        "七",
        Some("num7Button"),
        Some([100, 200, 50, 40]),
    );
    assert_eq!(row, "  ref=7 Button '七' AutomationId=num7Button bbox=[100,200,50,40]");
}

#[test]
fn serialize_row_omits_empty_automation_id_and_bbox() {
    let row = serialize_row(0, 1, "Pane", "计算器", Some(""), None);
    assert_eq!(row, "ref=1 Pane '计算器'");
}

#[test]
fn serialize_row_clamps_long_name() {
    let long_name = "x".repeat(120);
    let row = serialize_row(0, 2, "Text", &long_name, None, None);
    // 名被截断为 80 字符 + '…'（省略号在引号内，行尾为闭合引号）。
    assert!(row.contains('…'), "row: {row}");
    assert!(row.chars().count() < 120);
}

#[test]
fn ui_state_allocates_monotonic_refs() {
    let state = UiState::new();
    let entry = RefEntry {
        runtime_id: Some(vec![1, 2]),
        automation_id: Some("a".into()),
        path: None,
        name: "n".into(),
        control_type: "Button".into(),
        pid: 1,
        hwnd: Some(99),
        window_title: "w".into(),
        bbox: None,
    };
    let first = state.register(entry.clone());
    let second = state.register(entry);
    assert_eq!(first + 1, second);
    assert_eq!(state.entry(first).unwrap().name, "n");
    assert!(state.entry(999).is_none());
}

#[test]
fn begin_snapshot_invalidates_previous_refs() {
    // ADR-009 D1/D2：新快照整体替换登记表，旧 ref 立即失效（而非静默复用）。
    let state = UiState::new();
    let first_snapshot = state.begin_snapshot();
    let entry = RefEntry {
        runtime_id: Some(vec![1]),
        automation_id: None,
        path: None,
        name: "n".into(),
        control_type: "Button".into(),
        pid: 1,
        hwnd: None,
        window_title: "w".into(),
        bbox: None,
    };
    let old_ref = state.register(entry.clone());
    assert!(state.entry(old_ref).is_some());

    let second_snapshot = state.begin_snapshot();
    assert_ne!(first_snapshot, second_snapshot);
    assert!(
        state.entry(old_ref).is_none(),
        "old ref must be invalidated by a new snapshot"
    );

    // 新快照内登记的 ref 可正常解析，且编号继续单调递增（不复用旧编号）。
    let new_ref = state.register(entry);
    assert!(new_ref > old_ref);
    assert!(state.entry(new_ref).is_some());
}
