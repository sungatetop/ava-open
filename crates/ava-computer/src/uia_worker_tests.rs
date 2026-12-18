//! `uia_worker` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn entry() -> RefEntry {
    RefEntry {
        runtime_id: Some(vec![42, 7]),
        automation_id: Some("num7Button".into()),
        path: None,
        name: "七".into(),
        control_type: "Button".into(),
        pid: 4242,
        hwnd: Some(1234),
        window_title: "计算器".into(),
        bbox: Some([10, 20, 30, 40]),
    }
}

#[test]
fn stale_message_mentions_automation_id_and_guidance() {
    let message = stale_message(&entry());
    assert!(message.contains("num7Button"), "message: {message}");
    assert!(message.contains("call UiSnapshot again"), "message: {message}");
}

#[test]
fn stale_message_includes_runtime_id() {
    // ADR-009：RuntimeId 是重解析首选依据，诊断文案须带上它便于定位。
    let message = stale_message(&entry());
    assert!(message.contains("RuntimeId='42/7'"), "message: {message}");
}

#[test]
fn root_matches_hit_on_runtime_id() {
    // 窗口根 ref 的重解析依赖此项：`from_ref` 不含根自身，须单独直判。
    let entry = entry();
    assert!(root_matches(&entry, Some(&[42, 7])));
}

#[test]
fn root_matches_rejects_other_or_missing_root_runtime_id() {
    // 只认真值相等：RuntimeId 不同、窗口根取不到 RuntimeId 均不命中。
    let entry = entry();
    assert!(!root_matches(&entry, Some(&[42, 8])));
    assert!(!root_matches(&entry, None));
}

#[test]
fn root_matches_ignores_entries_without_runtime_id() {
    // 无 RuntimeId 时不得按 Name+ControlType 猜根：子元素与窗口同名同类型时
    // 会把动作打到窗口上，宁可不命中、交给子树 matcher。
    let mut entry = entry();
    entry.runtime_id = None;
    entry.name = "记事本".into();
    entry.control_type = "Window".into();
    assert!(!root_matches(&entry, Some(&[42, 7])));
    assert!(!root_matches(&entry, None));
}

#[test]
fn unverified_outcome_carries_guidance_note() {
    // P2-1：未做后置校验的动作必须带 verified=false 与重新快照提示。
    let outcome = unverified_outcome("Invoke", "pattern", "Invoke is asynchronous; call UiSnapshot to confirm the UI changed.");
    assert_eq!(outcome.pattern, "Invoke");
    assert_eq!(outcome.resolved, "pattern");
    assert!(!outcome.verified);
    assert!(outcome.note.unwrap().contains("UiSnapshot"));
}

#[test]
fn verified_outcome_has_no_note() {
    let outcome = verified_outcome("Value");
    assert_eq!(outcome.pattern, "Value");
    assert_eq!(outcome.resolved, "pattern");
    assert!(outcome.verified);
    assert!(outcome.note.is_none());
}

/// 构造去重键测试用的元素信息。
fn info(
    runtime_id: Option<Vec<i32>>,
    name: &str,
    automation_id: Option<&str>,
    bbox: Option<[i32; 4]>,
) -> ElementInfo {
    ElementInfo {
        control_type: "MenuItem".into(),
        name: name.into(),
        automation_id: automation_id.map(Into::into),
        runtime_id,
        bbox,
        offscreen: false,
        enabled: true,
        pid: 4242,
    }
}

#[test]
fn element_key_prefers_runtime_id() {
    // ADR-013 D3：RuntimeId 桌面内唯一，优先作为去重键。
    let with_rid = info(Some(vec![42, 7]), "退出", Some("Exit"), Some([0, 0, 10, 10]));
    // 同 RuntimeId、其余属性全不同 → 仍视为同一元素（菜单重遍历时属性可能变）。
    let same_rid = info(Some(vec![42, 7]), "退出 ", None, Some([1, 1, 20, 20]));
    assert_eq!(element_key(&with_rid), element_key(&same_rid));
}

#[test]
fn element_key_isolates_distinct_runtime_ids() {
    let a = info(Some(vec![42, 7]), "新建", None, None);
    let b = info(Some(vec![42, 8]), "新建", None, None);
    assert_ne!(element_key(&a), element_key(&b));
}

#[test]
fn element_key_falls_back_to_attribute_composite() {
    // 无 RuntimeId 时用 control_type|name|automation_id|bbox 复合键。
    let base = info(None, "自动换行", Some("Wrap"), Some([0, 0, 10, 10]));
    let same = info(None, "自动换行", Some("Wrap"), Some([0, 0, 10, 10]));
    assert_eq!(element_key(&base), element_key(&same));

    // 任一参与字段不同即视为不同元素。
    let other_name = info(None, "全选", Some("Wrap"), Some([0, 0, 10, 10]));
    let other_aid = info(None, "自动换行", Some("SelectAll"), Some([0, 0, 10, 10]));
    let other_bbox = info(None, "自动换行", Some("Wrap"), Some([0, 0, 10, 11]));
    assert_ne!(element_key(&base), element_key(&other_name));
    assert_ne!(element_key(&base), element_key(&other_aid));
    assert_ne!(element_key(&base), element_key(&other_bbox));
}

/// ADR-013 验证方式：对真实 WinUI 应用开启 `expand_menus` 后，快照应捕获到
/// 菜单子项，且元素数显著多于关闭时；关闭时保持既有行为。
///
/// 需真实交互桌面 + 已启动记事本（`notepad.exe`），故标记忽略。
#[tokio::test]
#[ignore = "requires a real Windows desktop with notepad.exe running"]
async fn expand_menus_captures_winui_menu_items() {
    use crate::ui_state::UiState;

    let state = Arc::new(UiState::new());
    let baseline = super::snapshot(
        &state,
        SnapshotTarget::WindowTitle("Notepad".into()),
        8,
        400,
        false,
    )
    .await
    .expect("基线快照失败");
    let expanded = super::snapshot(
        &state,
        SnapshotTarget::WindowTitle("Notepad".into()),
        8,
        400,
        true,
    )
    .await
    .expect("展开快照失败");

    let joined = expanded.lines.join("\n");
    println!("=== baseline({}) ===\n{}", baseline.lines.len(), baseline.lines.join("\n"));
    println!("=== expanded({}) ===\n{joined}", expanded.lines.len());
    // 三个菜单各自至少有子项被捕获（ADR-013 D1 逐个展开）。
    for expected in ["新建标签页", "退出", "全选", "自动换行"] {
        assert!(
            joined.contains(expected),
            "展开快照缺少菜单子项 '{expected}'；实际 {count} 行",
            count = expanded.lines.len()
        );
    }
    // 关闭时不应出现仅在展开态可见的菜单子项。
    let baseline_joined = baseline.lines.join("\n");
    assert!(
        !baseline_joined.contains("自动换行"),
        "expand_menus=false 不应捕获展开态菜单子项"
    );
    assert!(
        expanded.lines.len() > baseline.lines.len(),
        "展开快照元素数应更多: baseline={} expanded={}",
        baseline.lines.len(),
        expanded.lines.len()
    );
}
